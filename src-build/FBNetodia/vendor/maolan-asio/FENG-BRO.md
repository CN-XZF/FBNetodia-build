Based on maolan-asio 0.0.1 from crates.io (BSD-2-Clause).
Upstream https://github.com/maolan/asio at 29a506f6b34f5eaf7b70313266b238e69dd65363.
Local changes keep the ASIO callback table alive through disposal, isolate
notifications from the audio thread, validate buffers, honor the driver's
preferred period, report the actual negotiated size and enumerate native drivers only.
Use a valid Windows HWND and handle right-aligned 16/18/20/24-bit PCM containers.
