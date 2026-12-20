# 酷狗音乐接入核查

公共接口提交 `34f46a9` 将索引 1 绑定到[酷狗音乐官网](https://www.kugou.com/)。搜索支持中文、Kugou 和域名。浏览器内的账号与桌面播放器分开。

[酷狗开放组件](https://open.kugou.com/docs/open-player/)和 [SDK 说明](https://open.kugou.com/docs/mini-player/player_sdk_compliance.html)列出 Android、iOS，面向嵌入式音乐播放。Windows 聚合播放器的官方直连登录、个人歌单、点播权限和配额仍待确认。本项目未获对应授权，当前只开放官网。

可参考 [MoeKoe 的登录界面](https://github.com/MoeKoeMusic/MoeKoeMusic/blob/6f7c335d5fbd07ff7ea35357aa144af2f4ba7914/src/views/Login.vue)。获准后先测试官方支持的验证方式、取消、过期、重启恢复和多页歌单。用授权测试账号核对歌单归属、只读限制和写入回读，再分别验证搜索、歌词、试听、整曲与会员音质。真实账号验证待完成。
