use std::path::{Path as FsPath, PathBuf};

use axum::{
    extract::{Path, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
};

use crate::{browse, markdown, office, ui, App};

pub enum Lookup {
    Found(PathBuf),
    Missing,
    Denied,
}

/// 把 URL 里的相对路径解析成磁盘路径，并保证没有逃出根目录。
pub fn resolve(root: &FsPath, rel: &str) -> Lookup {
    if rel.contains('\0') {
        return Lookup::Missing;
    }
    let joined = root.join(rel);
    match std::fs::canonicalize(&joined) {
        Ok(path) => {
            if path.starts_with(root) {
                Lookup::Found(path)
            } else {
                Lookup::Denied
            }
        }
        Err(_) => Lookup::Missing,
    }
}

pub async fn root_handler(State(app): State<App>) -> Response {
    dispatch(app, String::new()).await
}

pub async fn handler(State(app): State<App>, Path(rel): Path<String>) -> Response {
    dispatch(app, rel).await
}

/// `/__raw/<path>`：不管什么类型，一律返回原始字节。
pub async fn raw_handler(State(app): State<App>, Path(rel): Path<String>) -> Response {
    match resolve(app.root.as_ref(), &rel) {
        Lookup::Found(path) if path.is_file() => raw_file(&path).await,
        Lookup::Denied => forbidden(),
        _ => not_found(),
    }
}

/// `/__download/<path>`：以附件形式下载原文件。
pub async fn download_handler(State(app): State<App>, Path(rel): Path<String>) -> Response {
    match resolve(app.root.as_ref(), &rel) {
        Lookup::Found(path) if path.is_file() => {
            let bytes = match tokio::fs::read(&path).await {
                Ok(b) => b,
                Err(_) => return not_found(),
            };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "download".to_string());
            let disposition = content_disposition(&name);
            let mut resp = raw_bytes(&path, bytes);
            if let Ok(v) = HeaderValue::from_str(&disposition) {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, v);
            }
            resp
        }
        Lookup::Denied => forbidden(),
        _ => not_found(),
    }
}

fn content_disposition(name: &str) -> String {
    // ASCII 兜底名：非 ASCII 和引号/反斜杠替换成下划线
    let fallback: String = name
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded = ui::enc_query(name);
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

async fn dispatch(app: App, rel: String) -> Response {
    let root = app.root.as_ref();
    match resolve(root, &rel) {
        Lookup::Denied => forbidden(),
        Lookup::Missing => not_found(),
        Lookup::Found(path) => {
            if path.is_dir() {
                if !rel.is_empty() && !rel.ends_with('/') {
                    return Redirect::permanent(&format!("/{}/", ui::enc_path(&rel)))
                        .into_response();
                }
                browse::render(&app, &path, &rel).await
            } else if ui::is_markdown(&path) {
                markdown::render_page(&app, &path, &rel).await
            } else if let Some(kind) = ui::office_kind(&path) {
                office::render_page(&app, &path, &rel, kind).await
            } else if ui::is_html(&path) {
                html_file(&path, &rel).await
            } else {
                raw_file(&path).await
            }
        }
    }
}

pub async fn raw_file(path: &FsPath) -> Response {
    let bytes = match tokio::fs::read(path).await {
        Ok(b) => b,
        Err(_) => return not_found(),
    };
    raw_bytes(path, bytes)
}

/// 原样返回 HTML，并在页面右上角注入一个下载按钮。
async fn html_file(path: &FsPath, rel: &str) -> Response {
    let bytes = match tokio::fs::read(path).await {
        Ok(b) => b,
        Err(_) => return not_found(),
    };
    let html = String::from_utf8_lossy(&bytes).to_string();
    let btn = format!(
        r##"<a class="docserver-dl" href="/__download/{}" title="下载原文件">↓ 下载</a><style>.docserver-dl{{position:fixed;top:12px;right:12px;z-index:2147483647;display:inline-flex;align-items:center;gap:4px;padding:5px 12px;border-radius:8px;background:#ffffff;color:#1f2328;border:1px solid #d0d7de;box-shadow:0 2px 8px rgba(0,0,0,.12);font:500 13px/1.6 -apple-system,BlinkMacSystemFont,"Segoe UI","Noto Sans CJK SC",sans-serif;text-decoration:none;opacity:.85}}.docserver-dl:hover{{opacity:1;text-decoration:none}}</style>"##,
        ui::enc_path(rel)
    );
    let lower = html.to_ascii_lowercase();
    let injected = match lower.rfind("</body>") {
        Some(pos) => format!("{}{}{}", &html[..pos], btn, &html[pos..]),
        None => format!("{html}{btn}"),
    };
    let mime = "text/html; charset=utf-8";
    (
        [
            (header::CONTENT_TYPE, mime.to_string()),
            (header::CACHE_CONTROL, "no-cache".to_string()),
        ],
        injected,
    )
        .into_response()
}

fn raw_bytes(path: &FsPath, bytes: Vec<u8>) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream().to_string();
    let content_type = if mime.starts_with("text/")
        || mime.contains("javascript")
        || mime.contains("json")
        || mime == "image/svg+xml"
    {
        format!("{mime}; charset=utf-8")
    } else {
        mime
    };

    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache".to_string()),
        ],
        bytes,
    )
        .into_response()
}

pub fn not_found() -> Response {
    let body = ui::page(
        "404",
        r#"<main class="wrap"><h1>404</h1><p class="muted">这个路径不存在，或者不是一个文件。</p><p><a href="/">回到根目录</a></p></main>"#,
        "",
    );
    (StatusCode::NOT_FOUND, axum::response::Html(body)).into_response()
}

pub fn forbidden() -> Response {
    let body = ui::page(
        "403",
        r#"<main class="wrap"><h1>403</h1><p class="muted">这个路径在服务目录之外。</p><p><a href="/">回到根目录</a></p></main>"#,
        "",
    );
    (StatusCode::FORBIDDEN, axum::response::Html(body)).into_response()
}