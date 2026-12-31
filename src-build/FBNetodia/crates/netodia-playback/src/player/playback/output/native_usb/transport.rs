//! USB redirector x64 ABI. All handles, registrations and outstanding requests belong
//! to one worker. No DLL lookup in the music folder, current directory or PATH.
#![allow(unsafe_code, reason = "Windows overlapped I/O and the UsbDkHelper C ABI")]
use libloading::os::windows::Library;
use std::io::{Error, Result};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent};

pub(super) const DLL: &str = r"C:\Program Files\UsbDk Runtime Library\UsbDkHelper.dll";
const DEVICE: &[u8] = &[18, 1, 0, 2, 239, 2, 1, 64, 2, 51, 7, 67, 1, 0, 1, 2, 3, 1];

#[repr(C)]
#[derive(Clone, Copy)]
struct Id {
    device: [u16; 200],
    instance: [u16; 200],
}
#[repr(C)]
struct Info {
    id: Id,
    filter: u64,
    port: u64,
    speed: u64,
    desc: [u8; 18],
}
#[repr(C)]
struct Config {
    id: Id,
    index: u64,
}
#[repr(C)]
#[derive(Default)]
struct Request {
    ep: u64,
    buffer: u64,
    len: u64,
    kind: u64,
    count: u64,
    sizes: u64,
    bytes: u64,
    status: u64,
    packets: u64,
}
const _: () = assert!(size_of::<Info>() == 848 && size_of::<Request>() == 72);
type Submit = unsafe extern "C" fn(HANDLE, *mut Request, *mut OVERLAPPED) -> i32;
struct Api {
    list: unsafe extern "C" fn(*mut *mut Info, *mut u32) -> i32,
    free: unsafe extern "C" fn(*mut Info),
    config: unsafe extern "C" fn(*mut Config, *mut *mut u8, *mut u32) -> i32,
    release: unsafe extern "C" fn(*mut u8),
    start: unsafe extern "C" fn(*mut Id) -> HANDLE,
    stop: unsafe extern "C" fn(HANDLE) -> i32,
    system: unsafe extern "C" fn(HANDLE) -> HANDLE,
    alt: unsafe extern "C" fn(HANDLE, u64, u64) -> i32,
    read: Submit,
    write: Submit,
    _module: Library,
}

impl Api {
    fn load() -> Result<Self> {
        // SAFETY: only the installed runtime in Program Files and system dependencies.
        // Symbol signatures follow UsbDkHelper.h. Keep the library alive past all calls.
        unsafe {
            let dll =
                Library::load_with_flags(DLL, 0x0000_0800 | 0x0000_0100).map_err(Error::other)?;
            Ok(Self {
                list: *dll.get(b"UsbDk_GetDevicesList\0").map_err(Error::other)?,
                free: *dll.get(b"UsbDk_ReleaseDevicesList\0").map_err(Error::other)?,
                config: *dll.get(b"UsbDk_GetConfigurationDescriptor\0").map_err(Error::other)?,
                release: *dll
                    .get(b"UsbDk_ReleaseConfigurationDescriptor\0")
                    .map_err(Error::other)?,
                start: *dll.get(b"UsbDk_StartRedirect\0").map_err(Error::other)?,
                stop: *dll.get(b"UsbDk_StopRedirect\0").map_err(Error::other)?,
                system: *dll.get(b"UsbDk_GetRedirectorSystemHandle\0").map_err(Error::other)?,
                alt: *dll.get(b"UsbDk_SetAltsetting\0").map_err(Error::other)?,
                read: *dll.get(b"UsbDk_ReadPipe\0").map_err(Error::other)?,
                write: *dll.get(b"UsbDk_WritePipe\0").map_err(Error::other)?,
                _module: dll,
            })
        }
    }

    fn find(&self) -> Result<Id> {
        let mut ptr = null_mut();
        let mut count = 0;
        // SAFETY: the list and configuration are owned by UsbDk, read only until
        // released with their respective APIs. Only an owned identifier escapes.
        unsafe {
            if (self.list)(&raw mut ptr, &raw mut count) == 0 || ptr.is_null() {
                return Err(Error::other("UsbDk enumeration unavailable"));
            }
            let found = {
                let mut devices = std::slice::from_raw_parts(ptr, count as usize)
                    .iter()
                    .filter(|item| item.speed == 3 && item.desc == DEVICE);
                match (devices.next(), devices.next()) {
                    (Some(item), None) => Some(item.id),
                    _ => None,
                }
            };
            (self.free)(ptr);
            let id = found.ok_or_else(|| {
                Error::other("Connect exactly one supported high-speed SPACE PRO AT")
            })?;
            let mut cfg = Config { id, index: 0 };
            let mut bytes = null_mut();
            let mut len = 0;
            if (self.config)(&raw mut cfg, &raw mut bytes, &raw mut len) == 0 || bytes.is_null() {
                return Err(Error::other("USB configuration unavailable"));
            }
            let correct =
                super::profile::matches_config(std::slice::from_raw_parts(bytes, len as usize));
            (self.release)(bytes);
            if !correct {
                return Err(Error::other("Unexpected SPACE PRO AT interface layout"));
            }
            Ok(id)
        }
    }
}

pub(super) struct Device {
    api: Api,
    handle: HANDLE,
    system: HANDLE,
}

impl Device {
    pub(super) fn open() -> Result<Self> {
        let api = Api::load()?;
        let mut id = api.find()?;
        // SAFETY: an owned id from this module, only one redirect per device.
        unsafe {
            let handle = (api.start)(&raw mut id);
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return Err(Error::other("UsbDk could not redirect SPACE PRO AT"));
            }
            let system = (api.system)(handle);
            if system.is_null() || system == INVALID_HANDLE_VALUE {
                (api.stop)(handle);
                return Err(Error::other("Invalid redirector handle"));
            }
            Ok(Self { api, handle, system })
        }
    }
    pub(super) fn alt(&self, setting: u8) -> Result<()> {
        // SAFETY: the descriptor check pins interface 2 and its alternate settings.
        if unsafe { (self.api.alt)(self.handle, 2, u64::from(setting)) } == 0 {
            return Err(Error::other("Could not select UAC2 streaming interface"));
        }
        Ok(())
    }

    pub(super) fn verify_streaming_interface(&self, alt: u8) -> Result<()> {
        // Standard GET_INTERFACE, recipient AS interface 2. Reject a failed
        // alternate-setting change before letting any DSD byte reach the DAC.
        let mut io = Transfer::new(self, 0, 9, 0)?;
        io.data[..8].copy_from_slice(&[0x81, 10, 0, 0, 2, 0, 1, 0]);
        io.start(true, 9)?;
        io.complete()?;
        if io.request.bytes != 1 || io.data[8] != alt {
            return Err(Error::other("Unexpected UAC2 alternate setting"));
        }
        Ok(())
    }

    pub(super) fn control<const N: usize>(
        &self,
        read: bool,
        value: u16,
        unit: u8,
        data: [u8; N],
    ) -> Result<[u8; N]> {
        let mut io = Transfer::new(self, 0, 8 + N, 0)?;
        let [lo, hi] = value.to_le_bytes();
        let len = u8::try_from(N).map_err(Error::other)?;
        io.data[..8].copy_from_slice(&[if read { 0xa1 } else { 0x21 }, 1, lo, hi, 1, unit, len, 0]);
        io.data[8..].copy_from_slice(&data);
        io.start(read, N + 8)?;
        io.complete()?;
        if io.request.bytes != N as u64 {
            return Err(Error::other("Short UAC2 control transfer"));
        }
        io.data[8..].try_into().map_err(Error::other)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: every Transfer borrows this Device and has drained by now.
        unsafe {
            (self.api.alt)(self.handle, 2, 0);
            (self.api.stop)(self.handle);
        }
    }
}

/// Kernel-visible buffers are fixed heap allocations. No references to their
/// contents are handed out between submission and confirmed completion.
pub(super) struct Transfer<'a> {
    device: &'a Device,
    ep: u8,
    request: Box<Request>,
    ov: Box<OVERLAPPED>,
    data: Box<[u8]>,
    sizes: Box<[u64]>,
    results: Box<[[u64; 2]]>,
    pending: bool,
}

impl<'a> Transfer<'a> {
    pub(super) fn new(device: &'a Device, ep: u8, capacity: usize, count: usize) -> Result<Self> {
        // SAFETY: a private unnamed manual-reset event, closed by Drop.
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(Error::last_os_error());
        }
        let mut ov = Box::<OVERLAPPED>::default();
        ov.hEvent = event;
        Ok(Self {
            device,
            ep,
            request: Box::default(),
            ov,
            data: vec![0; capacity].into_boxed_slice(),
            sizes: vec![4; count].into_boxed_slice(),
            results: vec![[0; 2]; count].into_boxed_slice(),
            pending: false,
        })
    }
    pub(super) fn feedback(&mut self) -> Result<()> {
        self.start(true, self.data.len())
    }
    pub(super) fn output(&mut self, sizes: &[u64], bytes: &[u8]) -> Result<()> {
        if self.pending
            || sizes.len() != self.sizes.len()
            || bytes.len() > self.data.len()
            || sizes.iter().sum::<u64>() != bytes.len() as u64
        {
            return Err(Error::other("Invalid USB audio buffer geometry"));
        }
        self.sizes.copy_from_slice(sizes);
        self.data[..bytes.len()].copy_from_slice(bytes);
        self.start(false, bytes.len())
    }
    fn start(&mut self, read: bool, len: usize) -> Result<()> {
        if self.pending {
            return Err(Error::other("USB transfer still pending"));
        }
        let iso = self.ep != 0;
        self.results.fill([0; 2]);
        *self.request = Request {
            ep: u64::from(self.ep),
            buffer: self.data.as_mut_ptr() as u64,
            len: len as u64,
            kind: if iso { 3 } else { 0 },
            count: self.sizes.len() as u64,
            sizes: if iso { self.sizes.as_ptr() as u64 } else { 0 },
            packets: if iso { self.results.as_mut_ptr() as u64 } else { 0 },
            ..Request::default()
        };
        let event = self.ov.hEvent;
        *self.ov = OVERLAPPED::default();
        self.ov.hEvent = event;
        let submit = if read { self.device.api.read } else { self.device.api.write };
        // SAFETY: private allocations have the ABI sizes and remain live and
        // untouched until completion, including cancellation during unwinding.
        unsafe {
            if ResetEvent(event) == 0 {
                return Err(Error::last_os_error());
            }
            match submit(self.device.handle, &raw mut *self.request, &raw mut *self.ov) {
                1 => Ok(()),
                2 => {
                    self.pending = true;
                    Ok(())
                }
                _ => Err(Error::other("UsbDk submission failed")),
            }
        }
    }
    pub(super) fn complete(&mut self) -> Result<&[u8]> {
        if self.pending {
            let mut transferred = 0;
            // SAFETY: the borrowed system handle and OVERLAPPED belong to this transfer.
            if unsafe {
                GetOverlappedResultEx(
                    self.device.system,
                    &raw const *self.ov,
                    &raw mut transferred,
                    500,
                    0,
                )
            } == 0
            {
                return Err(Error::last_os_error());
            }
            self.pending = false;
        }
        if self.request.status != 0
            || self
                .results
                .iter()
                .zip(self.sizes.iter())
                .any(|(r, size)| r[1] != 0 || r[0] != *size)
        {
            return Err(Error::other("USB packet status or feedback length invalid"));
        }
        Ok(&self.data)
    }
}

impl Drop for Transfer<'_> {
    fn drop(&mut self) {
        // SAFETY: CancelIoEx is asynchronous. Always drain before releasing storage.
        unsafe {
            if self.pending {
                let mut bytes = 0;
                CancelIoEx(self.device.system, &raw const *self.ov);
                GetOverlappedResult(self.device.system, &raw const *self.ov, &raw mut bytes, 1);
            }
            CloseHandle(self.ov.hEvent);
        }
    }
}
