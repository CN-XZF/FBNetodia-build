# Spotify 接入核查

2026 年 12 月 20 日（UTC）核查公共接口提交 `34f46a930c77f4770b34f310309ab1969343d157`。当前仅支持[打开 Spotify 官网](https://open.spotify.com/)。Feng Bro Music 尚无适用的聚合集成许可和应用配额。应用内登录、歌单、搜索、歌词、播放及音质均保持关闭。

## 开放条件

- **产品许可。** [开发者政策第 III 节第 5 项](https://developer.spotify.com/policy)限制与其他服务的流或内容集成，包括歌词。先取得覆盖本产品使用场景的明确许可，再评估对应功能。按[开发者公告](https://developer.spotify.com/blog/2026-12-08-updates-to-spotify-for-developers)，新版条款对新注册开发者在注册时适用，对现有开发者于 2027 年 1 月 7 日生效。
- **发布范围。** 上述公告说明 Personal 应用最多服务 5 名用户。公开发布前需核实获批层级、用户范围和可用端点。[个人层配额说明](https://developer.spotify.com/personal/documentation/web-api/concepts/rate-limits-personal)按开发者账户共享请求额度，具体分组阈值未公开。
- **桌面登录。** 获准后可评估[授权码与 PKCE](https://developer.spotify.com/personal/documentation/web-api/concepts/authorization-code-pkce-flow)。由项目方注册应用及回调，普通用户在官方页面完成授权。验证取消与重启恢复，并单独验收每项音乐数据权限。

## 复验

核对服务列表索引 2 对应 Spotify，未授权时即使已有其他平台会话也只允许打开官网。对应离线用例见 [platforms.rs](../../../src-build/FBNetodia/crates/netodia-app/src/platforms.rs)。获准后用独立测试歌单验证详情与翻页、写后回读及撤销授权。远程控制、试听和应用内整曲播放分别记录。真实账号和 Windows 实机验证均待测。
