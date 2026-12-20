# QQ 音乐接入核查

公共接口提交 `34f46a9` 将索引 0 绑定到 [QQ 音乐官网](https://y.qq.com/)。设置页可以按名称或域名筛选服务。系统浏览器完成的登录仅在官网生效。

[腾讯云接入说明](https://cloud.tencent.com/document/product/1081/50742)描述了物联网设备申请、绑定和音乐技能授权。项目尚无适用于 Windows 聚合播放器的直连许可和应用凭据。QQ 或微信身份信息本身无法证明拥有 QQ 音乐曲库与个人歌单权限。当前应用只允许打开官网。

可参考 [YAQMC 的登录交互](https://github.com/YAQMC/YAQMC/blob/main/docs/zh-CN/authentication.md)。若正式获准，分别验证扫码取消、账号恢复、收藏与自建歌单、空过滤页、重复页和歌曲详情。针对[部分歌单显示数量却缺少曲目](https://github.com/chthollyphile/folia-major/issues/529)的情况，需对照官方客户端核对末页及曲目数量。写入、搜索、歌词、试听、整曲和音质按权限独立验证。当前未测试真实账号。
