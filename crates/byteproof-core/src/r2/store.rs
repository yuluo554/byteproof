//! R2 result store (port of `byteproof/pack/store.py`): `.staging/` first,
//! atomic `os.replace` publish only after validation passes.

use super::contract::{
    breach, input, is_valid_delivery_id, output_name, KINDS, STAGING_DIR,
};
use super::jsonx::serialize;
use organ_core::exit::OrganError;
use organ_core::json::{self, py_repr_str, JsonValue};
use organ_core::io::decode_utf8;
use std::path::{Path, PathBuf};

fn safe_file_name(delivery_id: &str, kind: &str) -> Result<String, OrganError> {
    if !KINDS.contains(&kind) {
        return Err(breach(format!("未知结论文件类型：{}", kind)));
    }
    if !is_valid_delivery_id(&JsonValue::str(delivery_id)) {
        return Err(breach(format!("落盘 delivery_id 非法：{}", py_repr_str(delivery_id))));
    }
    let name = format!("{}.{}.json", delivery_id, kind);
    let safe = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-';
    if !name.chars().all(safe) {
        return Err(breach(format!(
            "落盘文件名含非法字符：{}",
            py_repr_str(&name)
        )));
    }
    Ok(name)
}

fn expand_user(path: &str) -> String {
    if path == "~" {
        if let Ok(home) = std::env::var("USERPROFILE") {
            return home;
        }
    }
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        if let Ok(home) = std::env::var("USERPROFILE") {
            return format!("{}{}{}", home, std::path::MAIN_SEPARATOR, rest);
        }
    }
    path.to_string()
}

/// `Path(p).resolve()` without following a non-existent tail.
pub fn resolve_path(path: &Path) -> PathBuf {
    if let Ok(real) = std::fs::canonicalize(path) {
        return real;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        if !parent.as_os_str().is_empty() || parent.is_absolute() {
            let resolved_parent = resolve_path(parent);
            return resolved_parent.join(name);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        return cwd.join(path);
    }
    path.to_path_buf()
}

fn base_dir(out_dir: &str) -> Result<PathBuf, OrganError> {
    let base = resolve_path(Path::new(&expand_user(out_dir)));
    if base.exists() && !base.is_dir() {
        return Err(input(format!("输出路径不是目录：{}", out_dir)));
    }
    Ok(base)
}

fn checked_child(parent: &Path, name: &str) -> Result<PathBuf, OrganError> {
    let parent_real = resolve_path(parent);
    let child = resolve_path(&parent_real.join(name));
    let is_direct_child = child.parent().map(|p| p == parent_real.as_path()).unwrap_or(false);
    if !child.starts_with(&parent_real) || !is_direct_child {
        return Err(breach(format!(
            "落盘路径越出输出目录：{}",
            py_repr_str(&child.to_string_lossy())
        )));
    }
    Ok(child)
}

fn check_output_file(path: &Path) -> Result<(), OrganError> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if !path.is_file() {
        return Err(input(format!("输出目录含非文件条目：{}", name)));
    }
    let parsed = output_name(&name);
    let ok = match &parsed {
        Some((id, _)) => is_valid_delivery_id(&JsonValue::str(id.clone())),
        None => false,
    };
    if !ok {
        return Err(input(format!(
            "输出目录只允许 <delivery_id>.{{manifest,profile,receipt,verify}}.json，发现：{}",
            name
        )));
    }
    Ok(())
}

fn sorted_dir_entries(dir: &Path) -> Result<Vec<(String, PathBuf)>, OrganError> {
    let mut items: Vec<(String, PathBuf)> = Vec::new();
    let handle = match std::fs::read_dir(dir) {
        Ok(h) => h,
        Err(e) => {
            return Err(organ_core::io::py_os_error(
                &dir.to_string_lossy(),
                &e,
            ))
        }
    };
    for entry in handle.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        items.push((name, entry.path()));
    }
    items.sort_by(|a, b| {
        a.0.to_lowercase()
            .cmp(&b.0.to_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    Ok(items)
}

pub fn check_output_dir(out_dir: &str) -> Result<(), OrganError> {
    let base = base_dir(out_dir)?;
    if !base.exists() {
        return Ok(());
    }
    for (name, path) in sorted_dir_entries(&base)? {
        if path.is_dir() {
            if name != STAGING_DIR {
                return Err(input(format!(
                    "输出目录含非契约子目录：{}（只允许 .staging/）",
                    name
                )));
            }
            for (_, sub) in sorted_dir_entries(&path)? {
                check_output_file(&sub)?;
            }
            continue;
        }
        check_output_file(&path)?;
    }
    Ok(())
}

fn write_staging(
    base: &Path,
    delivery_id: &str,
    kind: &str,
    payload: &JsonValue,
) -> Result<(PathBuf, PathBuf), OrganError> {
    let name = safe_file_name(delivery_id, kind)?;
    check_output_dir(&base.to_string_lossy())?;
    std::fs::create_dir_all(base).map_err(|e| organ_core::io::py_os_error(&base.to_string_lossy(), &e))?;
    let staging_dir = checked_child(base, STAGING_DIR)?;
    std::fs::create_dir_all(&staging_dir)
        .map_err(|e| organ_core::io::py_os_error(&staging_dir.to_string_lossy(), &e))?;
    let staging = checked_child(&staging_dir, &name)?;
    let final_path = checked_child(base, &name)?;
    let text = serialize(payload);
    std::fs::write(&staging, text.as_bytes())
        .map_err(|e| organ_core::io::py_os_error(&staging.to_string_lossy(), &e))?;
    Ok((staging, final_path))
}

pub type Validator = fn(&JsonValue) -> Result<(), OrganError>;

pub fn stage_and_publish(
    out_dir: &str,
    delivery_id: &str,
    kind: &str,
    payload: &JsonValue,
    validate: Option<Validator>,
) -> Result<String, OrganError> {
    let base = base_dir(out_dir)?;
    let (staging, final_path) = write_staging(&base, delivery_id, kind, payload)?;
    if let Some(check) = validate {
        check(payload)?;
    }
    std::fs::rename(&staging, &final_path).map_err(|e| {
        organ_core::io::py_os_error(&final_path.to_string_lossy(), &e)
    })?;
    Ok(final_path.to_string_lossy().to_string())
}

pub fn stage_only(out_dir: &str, delivery_id: &str, kind: &str, payload: &JsonValue) -> String {
    let attempt = (|| -> Result<String, OrganError> {
        let base = base_dir(out_dir)?;
        let (staging, _) = write_staging(&base, delivery_id, kind, payload)?;
        Ok(staging.to_string_lossy().to_string())
    })();
    match attempt {
        Ok(path) => path,
        Err(_) => String::new(),
    }
}

pub fn read_json_object(path: &str, label: &str) -> Result<JsonValue, OrganError> {
    let source = Path::new(path);
    if !source.is_file() {
        return Err(input(format!("{} 文件不存在：{}", label, path)));
    }
    let bytes = match std::fs::read(source) {
        Ok(b) => b,
        Err(e) => {
            let err = organ_core::io::py_os_error(path, &e);
            return Err(input(format!("{} 不可读：{}", label, err.message)));
        }
    };
    let text = decode_utf8(&bytes)?;
    let data = match json::parse(&text) {
        Ok(v) => v,
        Err(e) => return Err(input(format!("{} 不是合法 JSON：{}", label, e))),
    };
    if data.as_object().is_none() {
        return Err(input(format!("{} 必须是 JSON 对象", label)));
    }
    Ok(data)
}
