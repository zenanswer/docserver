use std::{
    collections::HashMap,
    path::{Path as FsPath, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    extract::{Multipart, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::json;
use tokio::io::AsyncWriteExt;

use crate::{serve, App};

/// 单次上传请求的大小上限（1 GiB）。
pub const MAX_UPLOAD: usize = 1024 * 1024 * 1024;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

type QueryMap = HashMap<String, String>;

fn json_response(status: StatusCode, value: serde_json::Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        value.to_string(),
    )
        .into_response()
}

/// 浏览器跨站发出的 POST 会带 Origin 头，必须和 Host 一致。
fn origin_ok(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let Some((_, rest)) = origin.split_once("://") else {
        return false;
    };
    let origin_host = rest.trim_end_matches('/');
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    origin_host.eq_ignore_ascii_case(host)
}

/// 规范化上传文件名：取 basename，拒绝空名、`.`、`..`、控制字符等。
fn sanitize_name(raw: &str, show_hidden: bool) -> Result<String, &'static str> {
    let name = raw.rsplit(['/', '\\']).next().unwrap_or("");
    if name.is_empty() || name == "." || name == ".." {
        return Err("文件名不合法");
    }
    if name.contains('\0') || name.chars().any(|c| c.is_control()) {
        return Err("文件名包含非法字符");
    }
    if name.starts_with('.') && !show_hidden {
        return Err("文件名不能以 . 开头");
    }
    if name.len() > 255 {
        return Err("文件名过长");
    }
    Ok(name.to_string())
}

fn resolve_dir(app: &App, rel: &str) -> Result<PathBuf, Response> {
    let rel = rel.trim_matches('/');
    match serve::resolve(app.root.as_ref(), rel) {
        serve::Lookup::Found(p) if p.is_dir() => Ok(p),
        serve::Lookup::Denied => Err(json_response(
            StatusCode::FORBIDDEN,
            json!({"ok": false, "error": "目录在服务目录之外"}),
        )),
        serve::Lookup::Missing => Err(json_response(
            StatusCode::NOT_FOUND,
            json!({"ok": false, "error": "目标目录不存在"}),
        )),
        _ => Err(json_response(
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "error": "目标不是目录"}),
        )),
    }
}

/// 检查目标文件是否已存在（包括悬空符号链接）。
fn target_exists(path: &FsPath) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// `POST /__upload?dir=<相对目录>&overwrite=1`
///
/// 请求体是 multipart/form-data，取第一个带文件名的字段，单个请求只接收一个文件。
pub async fn upload_handler(
    State(app): State<App>,
    Query(q): Query<QueryMap>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    if !app.upload {
        return json_response(
            StatusCode::FORBIDDEN,
            json!({"ok": false, "error": "上传功能已关闭（启动时使用了 --no-upload）"}),
        );
    }
    if !origin_ok(&headers) {
        return json_response(
            StatusCode::FORBIDDEN,
            json!({"ok": false, "error": "拒绝跨站上传请求"}),
        );
    }

    let dir_rel = q.get("dir").map(String::as_str).unwrap_or("");
    let dir = match resolve_dir(&app, dir_rel) {
        Ok(d) => d,
        Err(resp) => return resp,
    };
    let overwrite = q
        .get("overwrite")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    // 找到第一个带文件名的字段并处理
    loop {
        match multipart.next_field().await {
            Ok(Some(field)) => {
                if field.file_name().is_none() {
                    continue;
                }
                return process_field(&app, &dir, overwrite, field).await;
            }
            Ok(None) => {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    json!({"ok": false, "error": "请求里没有文件"}),
                );
            }
            Err(e) => {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    json!({"ok": false, "error": format!("读取上传内容失败：{e}")}),
                );
            }
        }
    }
}

async fn process_field(
    app: &App,
    dir: &FsPath,
    overwrite: bool,
    mut field: axum::extract::multipart::Field<'_>,
) -> Response {
    let raw_name = field.file_name().unwrap_or("").to_string();
    let name = match sanitize_name(&raw_name, app.show_hidden) {
        Ok(n) => n,
        Err(msg) => {
            return json_response(StatusCode::BAD_REQUEST, json!({"ok": false, "error": msg}));
        }
    };
    let target = dir.join(&name);
    if !overwrite && target_exists(&target) {
        return json_response(
            StatusCode::CONFLICT,
            json!({"ok": false, "conflict": name, "error": "同名文件已存在"}),
        );
    }
    if target.is_dir() {
        return json_response(
            StatusCode::CONFLICT,
            json!({"ok": false, "conflict": name, "error": "同名目录已存在"}),
        );
    }

    // 写临时文件，完成后原子 rename 到目标名
    let (tmp_path, mut file) = match create_temp(&dir).await {
        Ok(pair) => pair,
        Err(e) => {
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"ok": false, "error": format!("无法创建临时文件：{e}")}),
            );
        }
    };

    let mut written: u64 = 0;
    let mut failed: Option<String> = None;
    loop {
        match field.chunk().await {
            Ok(Some(bytes)) => {
                written += bytes.len() as u64;
                if written > MAX_UPLOAD as u64 {
                    failed = Some("文件超过大小限制".to_string());
                    break;
                }
                if let Err(e) = file.write_all(&bytes).await {
                    failed = Some(format!("写入失败：{e}"));
                    break;
                }
            }
            Ok(None) => break,
            Err(e) => {
                failed = Some(format!("上传中断：{e}"));
                break;
            }
        }
    }
    if failed.is_none() {
        if let Err(e) = file.flush().await {
            failed = Some(format!("写入失败：{e}"));
        }
    }
    drop(file);
    if let Some(msg) = failed {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return json_response(StatusCode::BAD_REQUEST, json!({"ok": false, "error": msg}));
    }

    // rename 前再确认一次冲突，缩小并发窗口
    if !overwrite && target_exists(&target) {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return json_response(
            StatusCode::CONFLICT,
            json!({"ok": false, "conflict": name, "error": "同名文件已存在"}),
        );
    }
    if let Err(e) = tokio::fs::rename(&tmp_path, &target).await {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"ok": false, "error": format!("保存失败：{e}")}),
        );
    }

    json_response(StatusCode::OK, json!({"ok": true, "name": name}))
}

async fn create_temp(dir: &FsPath) -> std::io::Result<(PathBuf, tokio::fs::File)> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    for _ in 0..16 {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".docserver-upload-{nanos}-{pid}-{n}.part"));
        match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .await
        {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "无法生成临时文件名",
    ))
}

/// `GET /__upload/check?dir=<相对目录>&name=<文件名>`
pub async fn check_handler(
    State(app): State<App>,
    Query(q): Query<QueryMap>,
) -> Response {
    if !app.upload {
        return json_response(
            StatusCode::FORBIDDEN,
            json!({"ok": false, "error": "上传功能已关闭"}),
        );
    }
    let dir_rel = q.get("dir").map(String::as_str).unwrap_or("");
    let dir = match resolve_dir(&app, dir_rel) {
        Ok(d) => d,
        Err(resp) => return resp,
    };
    let raw_name = q.get("name").map(String::as_str).unwrap_or("");
    let name = match sanitize_name(raw_name, app.show_hidden) {
        Ok(n) => n,
        Err(msg) => {
            return json_response(StatusCode::BAD_REQUEST, json!({"ok": false, "error": msg}));
        }
    };
    let exists = target_exists(&dir.join(&name));
    json_response(StatusCode::OK, json!({"ok": true, "exists": exists}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_name_strips_paths_and_rejects_bad_names() {
        assert_eq!(sanitize_name("dir/sub/a.txt", false).unwrap(), "a.txt");
        assert_eq!(sanitize_name("C:\\tmp\\a.txt", false).unwrap(), "a.txt");
        assert!(sanitize_name("", false).is_err());
        assert!(sanitize_name(".", false).is_err());
        assert!(sanitize_name("..", false).is_err());
        assert!(sanitize_name(".hidden", false).is_err());
        assert_eq!(sanitize_name(".hidden", true).unwrap(), ".hidden");
        assert!(sanitize_name("a\0b", false).is_err());
        assert!(sanitize_name(&"a".repeat(256), false).is_err());
        assert_eq!(sanitize_name("中文 名字.txt", false).unwrap(), "中文 名字.txt");
    }
}
