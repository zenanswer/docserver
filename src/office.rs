//! Office 文档（docx / xlsx / pptx）预览页面与内嵌媒体路由。

use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};

use axum::{
    extract::{Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
};

use crate::ooxml::Package;
use crate::{docx, serve, ui, xlsx, App};

pub async fn render_page(_app: &App, path: &FsPath, rel: &str, kind: &str) -> Response {
    let title = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "文档".to_string());

    if kind == "pptx" {
        return render_pptx_page(&title, rel);
    }

    let path_owned = path.to_path_buf();
    let rel_owned = rel.to_string();
    let kind_owned = kind.to_string();

    let result = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let mut pkg = Package::open(&path_owned)?;
        match kind_owned.as_str() {
            "docx" => docx::render(&mut pkg, &rel_owned),
            "xlsx" => xlsx::render(&mut pkg, &rel_owned),
            _ => Err("不支持的文件格式".to_string()),
        }
    })
    .await
    .unwrap_or_else(|e| Err(format!("预览任务失败：{e}")));

    let content = match result {
        Ok(html) => html,
        Err(msg) => format!(
            r#"<div class="office-error"><h2>无法预览</h2><p class="muted">{msg}</p><a class="btn" href="/__download/{dl}">下载原文件</a></div>"#,
            msg = ui::esc(&msg),
            dl = ui::enc_path(rel),
        ),
    };

    let body = format!(
        r#"<main class="office-page office-{kind}">
<nav class="crumbs">{crumbs}</nav>
<div class="office-head"><h1>{title}</h1></div>
{content}
</main>"#,
        kind = ui::esc(kind),
        crumbs = crumbs(rel),
        title = ui::esc(&title),
        content = content,
    );

    Html(ui::page_with_actions(
        &title,
        &body,
        "",
        &ui::download_button(rel),
    ))
    .into_response()
}

/// PPTX 由浏览器端的开源库 @meshesha/pptxjs（MIT）渲染。
fn render_pptx_page(title: &str, rel: &str) -> Response {
    let enc = ui::enc_path(rel);
    let body = format!(
        r#"<main class="office-page office-pptx">
<nav class="crumbs">{crumbs}</nav>
<div class="office-head"><h1>{title}</h1></div>
<div class="pptx-shell">
  <div id="pptx-viewer" class="pptx-viewer" data-src="/__raw/{enc}"></div>
  <div id="pptx-loading" class="pptx-loading muted">正在加载演示文稿…</div>
  <div id="pptx-error" class="office-error pptx-error" hidden>
    <h2>无法预览</h2>
    <p class="muted" id="pptx-error-msg">无法解析这个演示文稿</p>
    <a class="btn" href="/__download/{enc}">下载原文件</a>
  </div>
</div>
<script src="/__asset/pptxjs.umd.js"></script>
<script src="/__asset/pptx.js"></script>
</main>"#,
        crumbs = crumbs(rel),
        title = ui::esc(title),
        enc = enc,
    );
    Html(ui::page_with_actions(
        title,
        &body,
        "",
        &ui::download_button(rel),
    ))
    .into_response()
}

fn crumbs(rel: &str) -> String {
    let mut crumbs = String::from(r#"<a href="/">根目录</a>"#);
    let mut acc = String::new();
    let segments: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    for (i, seg) in segments.iter().enumerate() {
        acc.push_str(seg);
        if i + 1 == segments.len() {
            crumbs.push_str(&format!(
                r#"<span class="sep">/</span><span class="current">{}</span>"#,
                ui::esc(seg)
            ));
        } else {
            acc.push('/');
            crumbs.push_str(&format!(
                r#"<span class="sep">/</span><a href="/{}">{}</a>"#,
                ui::enc_path(&acc),
                ui::esc(seg)
            ));
        }
    }
    crumbs
}

/// `/__officemedia?doc=<文档相对路径>&entry=<zip 内条目路径>`：返回内嵌图片/媒体。
pub async fn media_handler(
    State(app): State<App>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let doc_rel = q.get("doc").cloned().unwrap_or_default();
    let entry = q.get("entry").cloned().unwrap_or_default();
    if !entry_allowed(&entry) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let doc_path: PathBuf = match serve::resolve(app.root.as_ref(), &doc_rel) {
        serve::Lookup::Found(p) if p.is_file() => p,
        serve::Lookup::Denied => return serve::forbidden(),
        _ => return serve::not_found(),
    };

    let data = tokio::task::spawn_blocking(move || -> Option<(Vec<u8>, String)> {
        let mut pkg = Package::open(&doc_path).ok()?;
        let bytes = pkg.media(&entry)?;
        let mime = mime_guess::from_path(&entry)
            .first_or_octet_stream()
            .to_string();
        Some((bytes, mime))
    })
    .await
    .ok()
    .flatten();

    let Some((bytes, mime)) = data else {
        return StatusCode::NOT_FOUND.into_response();
    };

    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, max-age=300".to_string()),
        ],
        bytes,
    )
        .into_response()
}

fn entry_allowed(entry: &str) -> bool {
    if entry.is_empty()
        || entry.starts_with('/')
        || entry.contains('\\')
        || entry.contains('\0')
        || entry.split('/').any(|s| s == ".." || s == ".")
    {
        return false;
    }
    const PREFIXES: [&str; 2] = ["word/media/", "xl/media/"];
    PREFIXES.iter().any(|p| entry.starts_with(p))
}
