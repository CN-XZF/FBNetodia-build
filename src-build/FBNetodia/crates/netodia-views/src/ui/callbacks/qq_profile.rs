//! One disposable `WebView2` STA per QQ session. The UI owns the only command sender.
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;

use netodia_platform::services::platform::qq_profile::{Rows, Tab, session};
use netodia_ui::{AppWindow, HomeItem, Nav};
use slint::{ComponentHandle, ModelRc, VecModel};

fn clear(ui: &AppWindow, failed: bool) {
    let nav = ui.global::<Nav>();
    nav.set_qq_epoch(nav.get_qq_epoch().wrapping_add(1));
    nav.set_qq_busy(false);
    nav.set_qq_connected(false);
    nav.set_qq_failed(failed);
    nav.set_qq_created(false);
    nav.set_qq_lists(ModelRc::default());
}

fn deliver(ui: &AppWindow, epoch: i32, tab: Tab, rows: Rows) {
    let nav = ui.global::<Nav>();
    if epoch != nav.get_qq_epoch() {
        return;
    }
    let items = rows
        .into_iter()
        .map(|(id, label)| HomeItem { original: id.into(), label: label.into() })
        .collect::<Vec<_>>();
    nav.set_qq_lists(ModelRc::new(VecModel::from(items)));
    nav.set_qq_created(tab == Tab::Created);
    nav.set_qq_connected(true);
    nav.set_qq_busy(false);
}

pub(super) fn wire(ui: &AppWindow) {
    let nav = ui.global::<Nav>();
    nav.set_qq_reader(true);
    let channel = Rc::new(RefCell::new(None::<mpsc::Sender<Tab>>));
    let close = Rc::clone(&channel);
    let weak = ui.as_weak();
    nav.on_clear_qq_lists(move || {
        close.borrow_mut().take();
        if let Some(ui) = weak.upgrade() {
            clear(&ui, false);
        }
    });
    let weak = ui.as_weak();
    nav.on_read_qq_lists(move |created| {
        let Some(ui) = weak.upgrade() else { return };
        let nav = ui.global::<Nav>();
        if nav.get_qq_busy() {
            return;
        }
        if nav.get_qq_connected() {
            let tab = if created { Tab::Created } else { Tab::Collected };
            if channel.borrow().as_ref().is_some_and(|tx| tx.send(tab).is_ok()) {
                nav.set_qq_busy(true);
            } else {
                clear(&ui, true);
            }
            return;
        }
        clear(&ui, false);
        let epoch = nav.get_qq_epoch();
        nav.set_qq_busy(true);
        let (tx, rx) = mpsc::channel();
        channel.replace(Some(tx));
        let weak = weak.clone();
        let worker = std::thread::Builder::new().name("qq-profile".into()).spawn(move || {
            let failed = session(&rx, |tab, rows| {
                let _ = weak.upgrade_in_event_loop(move |ui| deliver(&ui, epoch, tab, rows));
            })
            .is_err();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let nav = ui.global::<Nav>();
                if nav.get_qq_epoch() == epoch {
                    clear(&ui, failed);
                }
            });
        });
        if worker.is_err() {
            channel.borrow_mut().take();
            clear(&ui, true);
        }
    });
}
