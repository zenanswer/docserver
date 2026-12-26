# docserver

本地文档服务器：一个二进制，把任意文件夹变成可以浏览的文档站。

- **目录浏览**：面包屑、文件夹优先、自然排序（`file2` 在 `file10` 前）、按文件名过滤
- **Markdown**：GFM 渲染（表格、任务列表、脚注、删除线），相对图片、相对 `.md` 链接直接可用，右侧生成目录
- **图片**：查看器支持滚轮缩放（5%–1200%）、拖拽平移、双击切换适应/1:1、左右方向键翻页
- **Office 预览**：`.docx` 段落/标题/列表/表格/图片和 `.xlsx` 多工作表/日期/百分比/合并单元格由服务端纯 Rust 渲染；`.pptx` 在浏览器端用开源库 [@meshesha/pptxjs](https://github.com/meshesha/PPTXjs)（MIT，已内嵌进二进制）渲染，支持主题/版式/母版/形状/文本/表格/图片，离线可用
- **上传**：目录页按钮多选上传、整页拖拽上传、进度队列；同名文件可覆盖或跳过；默认开启，`--no-upload` 可关闭
- **下载**：列表每行有下载按钮；Markdown、图片查看器、Office 预览页右上角和 HTML 页面右上角都有下载按钮
- **HTML**：原样返回，页面里的相对图片和样式照常工作（会注入一个右上角下载按钮）
- **深浅色**：默认跟随系统，右上角可手动切换（记住选择）

## 编译与安装

```bash
cd ~/dev/docserver
cargo build --release
install -m755 target/x86_64-unknown-linux-musl/release/docserver ~/.local/bin/docserver
```

`.cargo/config.toml` 把默认目标设成 `x86_64-unknown-linux-musl`，所以 `cargo build --release`
直接产出**静态链接**的二进制（`ldd` 显示 `not a dynamic executable`），不依赖 glibc，
也不需要目标机器装 musl。想编动态链接版：

```bash
cargo build --release --target x86_64-unknown-linux-gnu
```

发布版由 `.github/workflows/release.yml` 在打 `v*` tag 时自动构建，
产出 `docserver-x86_64-unknown-linux-musl` 和 `docserver-aarch64-unknown-linux-musl`。

## 兼容性

| 项 | 范围 |
|---|---|
| libc | 不需要。静态链接 musl，不读目标机的 glibc 版本 |
| 内核 | Linux ≥ 3.2（Rust std 下限；2014 年后的发行版都满足） |
| 架构 | x86_64 与 aarch64（各自独立二进制，不能混用） |
| 运行时 | 单文件，无其他依赖

## 用法

```bash
docserver [DIR] [-h ADDR] [-p PORT] [-o] [--no-hide] [--no-upload]
```

| 参数 | 默认 | 说明 |
|---|---|---|
| `DIR` | `.` | 要服务的文件夹 |
| `-h, --host` | `0.0.0.0` | 监听地址 |
| `-p, --port` | `8080` | 端口，`0` 表示系统分配并打印真实端口 |
| `-o, --open` | 关 | 启动后打开浏览器 |
| `--no-hide` | 关 | 显示以 `.` 开头的文件 |
| `--no-upload` | 关 | 关闭上传接口和上传按钮 |
| `--help` | | 帮助（`-h` 已分配给 host） |

```bash
docserver .                       # 当前目录，0.0.0.0:8080
docserver ~/notes -p 0            # 系统分配端口
docserver ~/notes -h 127.0.0.1 -p 9000
```

启动输出：

```
docserver 0.1.0
  根目录  ~/notes
  端口    44615
  本机    http://127.0.0.1:44615
  局域网  http://192.168.1.20:44615
```

## 路由语义

| 路径 | 行为 |
|---|---|
| `/a/b/` | 目录列表；目录里有 `index.html` 时顶部给一个「打开页面」按钮 |
| `/a/x.md` | 渲染成页面，内嵌图片走原始文件，链接到其它 `.md` 继续渲染 |
| `/a/pic.png` | 原始字节（`Content-Type` 正确），HTML 里可以直接引用 |
| `/a/x.docx` `/a/x.xlsx` `/a/x.pptx` | Office 预览页（右上角带下载按钮） |
| `/__view/a/pic.png` | 图片查看器 |
| `/a/x.html` | 原样返回，页面自己的相对资源正常加载（右上角注入下载按钮） |
| `/__raw/<path>` | 强制原始字节（任何类型），Markdown 页脚「查看原文」用它 |
| `/__download/<path>` | 以附件形式下载原文件（中文文件名兼容） |
| `/__officemedia?doc=&entry=` | Office 文档内嵌图片等媒体 |
| `POST /__upload?dir=<目录>&overwrite=1` | 上传单个文件到指定目录，multipart 字段名 `file` |
| `GET /__upload/check?dir=<目录>&name=<文件名>` | 检查同名文件是否存在 |
| `/__asset/<name>` | 内置 CSS/JS（编译进二进制） |

## 查看器快捷键

| 操作 | 效果 |
|---|---|
| 滚轮 | 以光标为中心缩放 |
| 拖拽 | 平移 |
| 双击 | 适应窗口 ⇄ 原始大小 |
| `+` / `-` | 放大 / 缩小 |
| `0` / `1` | 适应窗口 / 原始大小 |
| `←` / `→` | 同目录上一张 / 下一张 |

## 第三方组件

- [@meshesha/pptxjs](https://github.com/meshesha/PPTXjs)（MIT）：浏览器端 PPTX 渲染，UMD 文件内嵌在 `assets/pptxjs.umd.js`，许可证见 `assets/pptxjs.LICENSE`

## 安全

- 所有路径 `canonicalize` 后必须落在根目录内，否则 403
- 指向根目录之外的符号链接不列出、也访问不到
- 上传默认开启；加 `--no-upload` 可关闭接口和界面按钮
- 上传先写临时文件再原子改名；校验文件名（不允许路径分隔符、控制字符、`.`/`..`），不允许以 `.` 开头（除非 `--no-hide`）
- 上传请求校验 `Origin` 与 `Host` 一致，拒绝跨站写入；单次请求上限 1 GiB
- 同名文件默认返回 409 不覆盖，前端弹窗选择覆盖或跳过
- 除上传外没有删除、编辑接口
- docx/xlsx 服务端解析有大小限制（文件 100 MB、单条目解压 32 MB、总解压 200 MB），加密文档或损坏文件返回「无法预览」并保留下载
- pptx 由浏览器端库解析，解析失败时同样显示「无法预览」并保留下载按钮

## 已知限制

- 不实现 HTTP Range 请求，超大视频不会边下边播（图片和文档不受影响）
- 代码块不做语法高亮（只有配色和复制按钮）
- 一次只服务一个根目录；要换目录就换 `DIR`
- Markdown 的脚注、任务列表都支持，但不支持 mermaid 图表
- Office 预览只支持 `.docx` / `.xlsx` / `.pptx`，旧版 `.doc` / `.xls` / `.ppt` 只能下载
- docx 不显示页眉页脚/批注/脚注/文本框；xlsx 超过 500 行 × 100 列会截断且不显示图表/图片
- pptx 由 PPTXjs 渲染，少量复杂效果（SmartArt、部分图表/动画、特殊字体）可能与 Office 有差异；加密或损坏文件会显示「无法预览」并保留下载按钮