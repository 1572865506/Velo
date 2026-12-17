//! 软件更新：检查 GitHub Release、下载安装包、SHA-256 校验与静默安装。
//!
//! 网络层直接使用 Windows 自带的 WinHTTP，不引入 reqwest / OpenSSL 等重型依赖。
//! 更新信息源固定为仓库 Release 的 `update.json`，只通过 HTTPS 访问。

use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

const REPO_OWNER: &str = "1572865506";
const REPO_NAME: &str = "Velo";
const UPDATE_MANIFEST_URL: &str =
    "https://github.com/1572865506/Velo/releases/latest/download/update.json";
const RELEASES_PAGE: &str = "https://github.com/1572865506/Velo/releases";
const MAX_MANIFEST_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub version: String,
    pub pub_date: String,
    pub notes: String,
    pub installer: String,
    pub sha256: String,
    pub page: String,
}

impl UpdateInfo {
    pub fn download_url(&self) -> String {
        format!(
            "https://github.com/{}/{}/releases/download/v{}/{}",
            REPO_OWNER, REPO_NAME, self.version, self.installer
        )
    }
}

#[derive(Clone, Debug)]
pub struct CheckResult {
    pub latest: UpdateInfo,
    /// 远端版本是否高于当前版本
    pub newer: bool,
}

#[derive(Clone, Debug)]
pub enum DownloadError {
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DownloadError::Cancelled => write!(f, "已取消下载"),
            DownloadError::Failed(msg) => write!(f, "{msg}"),
        }
    }
}

// ---------- 版本与更新信息 ----------

fn parse_version(s: &str) -> Option<Vec<u64>> {
    let s = s.trim().trim_start_matches(|c| c == 'v' || c == 'V');
    if s.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for part in s.split('.') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        out.push(part.parse::<u64>().ok()?);
    }
    if out.is_empty() || out.len() > 6 {
        return None;
    }
    Some(out)
}

fn version_is_newer(remote: &str, current: &str) -> bool {
    let (Some(a), Some(b)) = (parse_version(remote), parse_version(current)) else {
        return false;
    };
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

fn safe_installer_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && name.ends_with(".exe")
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn field(v: &serde_json::Value, key: &str) -> Result<String, String> {
    v.get(key)
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("更新信息缺少字段 {key}"))
}

fn parse_update_info(text: &str) -> Result<UpdateInfo, String> {
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|_| "更新信息不是有效的 JSON".to_string())?;
    let version_raw = field(&v, "version")?;
    let version = version_raw
        .trim_start_matches(|c| c == 'v' || c == 'V')
        .to_string();
    if parse_version(&version).is_none() {
        return Err("更新版本号格式无效".to_string());
    }
    let installer = field(&v, "installer")?;
    if !safe_installer_name(&installer) {
        return Err("更新信息中的安装包文件名无效".to_string());
    }
    let sha256 = field(&v, "sha256")?.to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("更新信息中的 SHA-256 校验值无效".to_string());
    }
    let page_raw = v
        .get("page")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let page = if page_raw.starts_with(&format!(
        "https://github.com/{}/{}/",
        REPO_OWNER, REPO_NAME
    )) {
        page_raw
    } else {
        RELEASES_PAGE.to_string()
    };
    let pub_date = v
        .get("pub_date")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let notes = v
        .get("notes")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    Ok(UpdateInfo {
        version,
        pub_date,
        notes,
        installer,
        sha256,
        page,
    })
}

// ---------- WinHTTP ----------

struct Handle(*mut c_void);

impl Handle {
    fn from_ptr(ptr: *mut c_void, context: &str) -> Result<Self, String> {
        if ptr.is_null() {
            Err(net_error(context))
        } else {
            Ok(Self(ptr))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct Timeouts {
    resolve: i32,
    connect: i32,
    send: i32,
    receive: i32,
}

const CHECK_TIMEOUTS: Timeouts = Timeouts {
    resolve: 4000,
    connect: 6000,
    send: 6000,
    receive: 8000,
};

const DOWNLOAD_TIMEOUTS: Timeouts = Timeouts {
    resolve: 5000,
    connect: 8000,
    send: 8000,
    receive: 20000,
};

const TRANSLATE_TIMEOUTS: Timeouts = Timeouts {
    resolve: 5000,
    connect: 8000,
    send: 8000,
    receive: 15000,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn net_error(context: &str) -> String {
    let code = unsafe { GetLastError() };
    match code {
        12002 => "连接超时，请检查网络后重试".to_string(),
        12007 => "无法解析更新服务器域名，请检查网络".to_string(),
        12029 | 12030 => "无法连接到 GitHub 更新服务器".to_string(),
        12175 => "HTTPS 安全连接失败，请检查系统时间或网络代理".to_string(),
        0 => format!("{context}"),
        _ => format!("{context}（网络错误 {code}）"),
    }
}

struct ParsedUrl<'a> {
    host: &'a str,
    port: u16,
    path: &'a str,
}

fn parse_https_url(url: &str) -> Result<ParsedUrl<'_>, String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "更新地址必须使用 HTTPS".to_string())?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if hostport.is_empty() || hostport.contains('@') || hostport.contains(' ') {
        return Err("更新地址无效".to_string());
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => {
            let port = p
                .parse::<u16>()
                .map_err(|_| "更新地址端口无效".to_string())?;
            if port == 0 {
                return Err("更新地址端口无效".to_string());
            }
            (h, port)
        }
        None => (hostport, INTERNET_DEFAULT_HTTPS_PORT),
    };
    if host.is_empty()
        || host.contains('/')
        || host.contains('\\')
        || host.contains('\0')
        || !path.starts_with('/')
    {
        return Err("更新地址无效".to_string());
    }
    Ok(ParsedUrl { host, port, path })
}

struct HttpResponse {
    // 字段顺序保证先关闭 request，再关闭 connect / session
    req: Handle,
    _conn: Handle,
    _session: Handle,
    total: u64,
}

fn query_status(req: *mut c_void) -> Result<u32, String> {
    let mut status: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(net_error("读取更新服务器响应失败"))
    } else {
        Ok(status)
    }
}

fn query_content_length(req: *mut c_void) -> u64 {
    let mut buf = [0u16; 32];
    let mut len = (buf.len() * std::mem::size_of::<u16>()) as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_CONTENT_LENGTH,
            std::ptr::null(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return 0;
    }
    let n = (len as usize / std::mem::size_of::<u16>()).min(buf.len());
    String::from_utf16_lossy(&buf[..n])
        .trim_matches(|c: char| c == '\0' || c.is_whitespace())
        .parse::<u64>()
        .unwrap_or(0)
}

fn http_get(url: &str, timeouts: &Timeouts) -> Result<HttpResponse, String> {
    let parsed = parse_https_url(url)?;
    let agent = wide(&format!("Velo/{}", APP_VERSION));
    let mut session_raw = unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    if session_raw.is_null() {
        session_raw = unsafe {
            WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        };
    }
    let session = Handle::from_ptr(session_raw, "无法初始化系统网络组件")?;
    let ok = unsafe {
        WinHttpSetTimeouts(
            session.0,
            timeouts.resolve,
            timeouts.connect,
            timeouts.send,
            timeouts.receive,
        )
    };
    if ok == 0 {
        return Err(net_error("设置网络超时失败"));
    }
    let host_w = wide(parsed.host);
    let conn = Handle::from_ptr(
        unsafe { WinHttpConnect(session.0, host_w.as_ptr(), parsed.port, 0) },
        "无法连接到更新服务器",
    )?;
    let verb = wide("GET");
    let path = wide(parsed.path);
    let req = Handle::from_ptr(
        unsafe {
            WinHttpOpenRequest(
                conn.0,
                verb.as_ptr(),
                path.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        },
        "无法创建更新请求",
    )?;
    // 跟随重定向，但禁止从 HTTPS 降级到 HTTP（GitHub 资源会重定向到 CDN）
    let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
    unsafe {
        WinHttpSetOption(
            req.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
    let ok = unsafe {
        WinHttpSendRequest(
            req.0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            0,
        )
    };
    if ok == 0 {
        return Err(net_error("发送更新请求失败"));
    }
    let ok = unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) };
    if ok == 0 {
        return Err(net_error("等待更新服务器响应失败"));
    }
    let status = query_status(req.0)?;
    if status != 200 {
        return Err(format!("更新服务器返回 HTTP {status}"));
    }
    let total = query_content_length(req.0);
    Ok(HttpResponse {
        req,
        _conn: conn,
        _session: session,
        total,
    })
}

fn read_chunk(req: *mut c_void, buf: &mut [u8]) -> Result<Option<usize>, String> {
    let mut avail: u32 = 0;
    let ok = unsafe { WinHttpQueryDataAvailable(req, &mut avail) };
    if ok == 0 {
        return Err(net_error("读取更新数据失败"));
    }
    if avail == 0 {
        return Ok(None);
    }
    let want = avail.min(buf.len() as u32);
    let mut read: u32 = 0;
    let ok = unsafe {
        WinHttpReadData(
            req,
            buf.as_mut_ptr() as *mut c_void,
            want,
            &mut read,
        )
    };
    if ok == 0 {
        return Err(net_error("读取更新数据失败"));
    }
    if read == 0 {
        return Ok(None);
    }
    Ok(Some(read as usize))
}

fn http_get_text(url: &str) -> Result<String, String> {
    let resp = http_get(url, &CHECK_TIMEOUTS)?;
    let mut out = Vec::new();
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        match read_chunk(resp.req.0, &mut buf)? {
            Some(n) => {
                if out.len() + n > MAX_MANIFEST_BYTES {
                    return Err("更新信息文件过大".to_string());
                }
                out.extend_from_slice(&buf[..n]);
            }
            None => break,
        }
    }
    String::from_utf8(out).map_err(|_| "更新信息不是有效的 UTF-8 文本".to_string())
}

/// 通用 HTTPS GET 文本请求（供翻译等轻量接口使用，限制响应体大小）
pub fn http_get_text_limited(url: &str, max_bytes: usize) -> Result<String, String> {
    let resp = http_get(url, &TRANSLATE_TIMEOUTS)
        .map_err(|e| e.replace("更新服务器", "翻译服务").replace("更新请求", "翻译请求").replace("更新数据", "翻译数据"))?;
    let mut out = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match read_chunk(resp.req.0, &mut buf) {
            Ok(Some(n)) => {
                if out.len() + n > max_bytes {
                    return Err("翻译服务返回内容过大".to_string());
                }
                out.extend_from_slice(&buf[..n]);
            }
            Ok(None) => break,
            Err(e) => return Err(e.replace("更新数据", "翻译数据")),
        }
    }
    String::from_utf8(out).map_err(|_| "翻译服务返回的内容不是有效文本".to_string())
}

// ---------- 对外接口 ----------

/// 请求 GitHub Release 上的 `update.json`，判断是否有比当前更高的版本。
pub fn check_update() -> Result<CheckResult, String> {
    let text = http_get_text(UPDATE_MANIFEST_URL)?;
    let latest = parse_update_info(&text)?;
    let newer = version_is_newer(&latest.version, APP_VERSION);
    Ok(CheckResult { latest, newer })
}

fn updates_dir() -> PathBuf {
    match std::env::var_os("LOCALAPPDATA") {
        Some(v) => PathBuf::from(v).join("Velo").join("updates"),
        None => std::env::temp_dir().join("Velo-updates"),
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{:02x}", b);
    }
    out
}

fn download_to_file(
    url: &str,
    part: &Path,
    expected_sha: &str,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<(), DownloadError> {
    let resp = http_get(url, &DOWNLOAD_TIMEOUTS).map_err(DownloadError::Failed)?;
    let total = resp.total;
    let file = std::fs::File::create(part)
        .map_err(|e| DownloadError::Failed(format!("无法创建更新文件：{e}")))?;
    let mut writer = std::io::BufWriter::with_capacity(256 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut downloaded: u64 = 0;
    on_progress(0, total);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(DownloadError::Cancelled);
        }
        let n = match read_chunk(resp.req.0, &mut buf).map_err(DownloadError::Failed)? {
            Some(n) => n,
            None => break,
        };
        writer
            .write_all(&buf[..n])
            .map_err(|e| DownloadError::Failed(format!("写入更新文件失败：{e}")))?;
        hasher.update(&buf[..n]);
        downloaded += n as u64;
        on_progress(downloaded, total);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(DownloadError::Cancelled);
    }
    writer
        .flush()
        .map_err(|e| DownloadError::Failed(format!("写入更新文件失败：{e}")))?;
    drop(writer);
    let got = hex_encode(&hasher.finalize());
    if !got.eq_ignore_ascii_case(expected_sha) {
        return Err(DownloadError::Failed(
            "文件校验失败（SHA-256 不匹配）".to_string(),
        ));
    }
    Ok(())
}

/// 通用的 HTTPS 下载 + SHA-256 校验入口（供 OCR 模型插件等复用）
pub fn download_url_to_file(
    url: &str,
    part: &Path,
    expected_sha: &str,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<(), DownloadError> {
    download_to_file(url, part, expected_sha, cancel, &mut on_progress)
}

/// 下载安装包到 `%LOCALAPPDATA%\Velo\updates`，完成 SHA-256 校验后返回本地路径。
pub fn download_installer(
    info: &UpdateInfo,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<PathBuf, DownloadError> {
    let dir = updates_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| DownloadError::Failed(format!("无法创建更新目录：{e}")))?;
    let dest = dir.join(&info.installer);
    let part = dir.join(format!("{}.part", info.installer));
    // 清理之前版本遗留的安装包与临时文件，避免更新目录无限增大
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name != info.installer
                && (name.ends_with(".exe.part") || (name.starts_with("Velo-Setup-") && name.ends_with(".exe")))
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let _ = std::fs::remove_file(&part);
    let url = info.download_url();
    let result = download_to_file(&url, &part, &info.sha256, cancel, &mut on_progress);
    if let Err(e) = result {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    if dest.exists() {
        let _ = std::fs::remove_file(&dest);
    }
    std::fs::rename(&part, &dest).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        DownloadError::Failed(format!("保存安装包失败：{e}"))
    })?;
    Ok(dest)
}

/// 启动 Inno Setup 静默安装。安装器会关闭当前 Velo、覆盖文件，并在静默安装完成后自动启动新版。
pub fn launch_installer(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err("安装包不存在，请重新下载".to_string());
    }
    let mut cmd = std::process::Command::new(path);
    cmd.args([
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/CLOSEAPPLICATIONS",
        // 更新时保留用户已有的快捷方式与文件关联选择，不重新改写默认打开方式
        "/MERGETASKS=!desktopicon,!fileassoc",
    ]);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("{e}"))
}

pub fn open_release_page(url: &str) -> Result<(), String> {
    let url = if url.starts_with(&format!(
        "https://github.com/{}/{}/",
        REPO_OWNER, REPO_NAME
    )) {
        url
    } else {
        RELEASES_PAGE
    };
    let op = wide("open");
    let file = wide(url);
    let hinst = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if hinst as isize > 32 {
        Ok(())
    } else {
        Err("无法打开浏览器，请手动访问 GitHub Releases 页面".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver() {
        assert!(version_is_newer("0.1.1", "0.1.0"));
        assert!(version_is_newer("0.1.10", "0.1.9"));
        assert!(version_is_newer("0.2.0", "0.1.99"));
        assert!(version_is_newer("1.0", "0.9.9"));
        assert!(!version_is_newer("0.1.0", "0.1.0"));
        assert!(!version_is_newer("0.1.0", "0.1.1"));
        assert!(!version_is_newer("v0.1.0", "0.1.0.0"));
        assert!(!version_is_newer("bad", "0.1.0"));
    }

    #[test]
    fn parses_manifest_and_validates_fields() {
        let text = r#"{
            "version": "0.2.0",
            "pub_date": "2026-12-20",
            "notes": "修复若干问题",
            "installer": "Velo-Setup-0.2.0.exe",
            "sha256": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "page": "https://github.com/1572865506/Velo/releases/tag/v0.2.0"
        }"#;
        let info = parse_update_info(text).unwrap();
        assert_eq!(info.version, "0.2.0");
        assert_eq!(info.sha256, "a".repeat(64));
        assert_eq!(
            info.download_url(),
            "https://github.com/1572865506/Velo/releases/download/v0.2.0/Velo-Setup-0.2.0.exe"
        );
        assert!(parse_update_info(&text.replace("Velo-Setup-0.2.0.exe", "../evil.exe")).is_err());
        assert!(parse_update_info(&text.replace(&"A".repeat(64), "xyz")).is_err());
        let fallback = parse_update_info(&text.replace(
            "https://github.com/1572865506/Velo/releases/tag/v0.2.0",
            "https://evil.example/x",
        ))
        .unwrap();
        assert_eq!(fallback.page, RELEASES_PAGE);
    }

    #[test]
    fn validates_https_urls() {
        let u = parse_https_url("https://github.com/a/b?x=1").unwrap();
        assert_eq!(u.host, "github.com");
        assert_eq!(u.port, 443);
        assert_eq!(u.path, "/a/b?x=1");
        assert!(parse_https_url("http://github.com/x").is_err());
        assert!(parse_https_url("https://user@github.com/x").is_err());
    }

    #[test]
    #[ignore]
    fn live_check_manifest() {
        let r = check_update().expect("live manifest check failed");
        println!(
            "latest={} newer={} installer={} notes={}",
            r.latest.version, r.newer, r.latest.installer, r.latest.notes
        );
        assert!(parse_version(&r.latest.version).is_some());
    }

    #[test]
    #[ignore]
    fn live_download_latest() {
        let r = check_update().expect("live manifest check failed");
        let cancel = AtomicBool::new(false);
        let mut last_pct = 101u64;
        let t0 = std::time::Instant::now();
        let path = download_installer(&r.latest, &cancel, |d, t| {
            if t > 0 {
                let pct = d * 100 / t;
                if pct != last_pct {
                    last_pct = pct;
                    println!("progress {pct}% ({d}/{t})");
                }
            }
        })
        .expect("live download failed");
        println!(
            "downloaded {} bytes_path={} in {:?}",
            std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
            path.display(),
            t0.elapsed()
        );
        assert!(path.is_file());
        let _ = std::fs::remove_file(&path);
    }
}