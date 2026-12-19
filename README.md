# FBNetodia

基于 [Netodia](https://github.com/HELPMEEADICE/Netodia) 的第三方网易云音乐桌面播放器修改版，使用 Rust 和 Slint 构建。

## 功能

- 增加 Hi-Res、高清臻音、超清母带和沉浸环绕声的音质请求选项。
- 支持原生播放优先和最高音源优先两种选源策略。
- 在歌曲或账号权限不支持目标音质时尝试可用档位，并提示实际结果。
- 分别查看音源和设备输出规格。原生 5.1 输出需要兼容的设备与声道布局。
- 保留 Netodia 的在线曲库、播放队列、歌词和本地音乐功能。

音质取决于曲目、会员权限和服务端返回结果。高清臻音与 Hi-Res 是独立档位。真实会员播放和多声道硬件效果需要在本机验证。

## Windows 使用

在本仓库的 [Actions](../../actions/workflows/windows-x64.yml) 中打开成功的运行，在 Artifacts 下载 **FBNetodia-Windows-x64**。完整解压后运行 `FBNetodia.exe`。在播放器中登录自己的网易云音乐账号，在音质菜单选择档位，在设置的播放和输出页面检查实际规格。

GitHub Actions 构建产物有保留期限。正式版本发布后，请优先从 [Releases](../../releases) 下载。请勿上传账号密码或 Cookie。

## 源码和构建

仓库根目录的 `source-part-00.bin`、`source-part-01.bin`、`source-part-02.bin` 按顺序拼接，即为完整的 `FBNetodia-source.zip`。工作流会核对其 SHA256。

在 Actions 中选择 **FBNetodia Windows x64 → Run workflow**，即可手动构建 Windows x64 便携版。需要仓库的 Actions 权限。

在 Windows 本地构建时，先安装 Rust 工具链、Visual Studio C++ 构建工具和 Windows SDK。解压源码后进入 `FBNetodia` 目录，执行：

```powershell
cargo build --release -p netodia --target x86_64-pc-windows-msvc --locked
```

程序位于 `target/x86_64-pc-windows-msvc/release/FBNetodia.exe`。源码内的 `rust-toolchain.toml` 指定 Rust 版本。

## 来源与许可

FBNetodia 基于 [Netodia](https://github.com/HELPMEEADICE/Netodia) 的提交 `673f61d`，上游源自 [Melodia / Tunebirch](https://github.com/KenanSalar/Tunebirch)。感谢原作者及贡献者。

项目遵循 [AGPL-3.0-or-later](LICENSE)，第三方组件许可见 [licenses](licenses/)。FBNetodia 与网易云音乐及其关联公司无隶属或官方授权关系。请遵守服务条款及相关版权规定。

