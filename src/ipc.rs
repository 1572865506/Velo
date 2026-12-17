//! 单实例文件转发：标签模式下从资源管理器再次打开文件时，
//! 把路径通过 Windows 命名管道交给已经运行的窗口，作为新标签加入。

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

type Handle = isize;

const INVALID_HANDLE_VALUE: Handle = -1;
const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
const PIPE_WAIT: u32 = 0x0000_0000;
const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;
const PIPE_UNLIMITED_INSTANCES: u32 = 255;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

#[link(name = "kernel32")]
extern "system" {
    fn CreateNamedPipeW(
        name: *const u16,
        open_mode: u32,
        pipe_mode: u32,
        max_instances: u32,
        out_buf: u32,
        in_buf: u32,
        timeout: u32,
        sec: *mut c_void,
    ) -> Handle;
    fn ConnectNamedPipe(h: Handle, overlapped: *mut c_void) -> i32;
    fn DisconnectNamedPipe(h: Handle) -> i32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        sec: *mut c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn ReadFile(h: Handle, buf: *mut u8, n: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
    fn WriteFile(
        h: Handle,
        buf: *const u8,
        n: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32;
}

#[link(name = "user32")]
extern "system" {
    /// 第二个实例由资源管理器启动时拥有前台权限，转交一份给正在运行的窗口，
    /// 这样接收文件后可以把最小化/被遮挡的旧窗口正常拉回前台。
    fn AllowSetForegroundWindow(process_id: u32) -> i32;
}

fn pipe_name_wide() -> Vec<u16> {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".to_string());
    let safe: String = user
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let name = format!("\\\\.\\pipe\\VeloSingleInstance-{safe}");
    std::ffi::OsStr::new(&name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn write_all(h: Handle, data: &[u8]) -> bool {
    let mut off = 0usize;
    while off < data.len() {
        let mut written = 0u32;
        let n = (data.len() - off).min(1 << 20) as u32;
        let ok = unsafe { WriteFile(h, data[off..].as_ptr(), n, &mut written, std::ptr::null_mut()) };
        if ok == 0 || written == 0 {
            return false;
        }
        off += written as usize;
    }
    true
}

/// 尝试把路径列表交给已有实例；没有已运行的实例时返回 false。
pub fn send_paths(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let name = pipe_name_wide();
    let mut h = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            0,
        )
    };
    if h == INVALID_HANDLE_VALUE {
        // 管道可能刚好被服务端切到下一个实例，给一次短暂等待再试；
        // 如果根本没有已运行实例，WaitNamedPipe 会立刻失败。
        let waited = unsafe { WaitNamedPipeW(name.as_ptr(), 150) };
        if waited == 0 {
            return false;
        }
        h = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_WRITE,
                0,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                0,
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return false;
        }
    }
    let payload = paths
        .iter()
        .filter_map(|p| p.to_str().map(|s| s.replace(['\r', '\n'], " ")))
        .collect::<Vec<_>>()
        .join("\n");
    unsafe {
        // ASFW_ANY：允许已有 Velo 实例在收到路径后把窗口恢复到前台
        AllowSetForegroundWindow(u32::MAX);
    }
    let ok = write_all(h, payload.as_bytes());
    unsafe { CloseHandle(h) };
    ok
}

/// 在当前进程启动命名管道服务端，收到其他实例转发来的路径后通过通道送回 UI 线程。
pub fn start_server() -> Receiver<Vec<PathBuf>> {
    let (tx, rx) = mpsc::channel::<Vec<PathBuf>>();
    let name = pipe_name_wide();
    thread::spawn(move || loop {
        let h = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            thread::sleep(Duration::from_millis(120));
            continue;
        }
        unsafe {
            let _ = ConnectNamedPipe(h, std::ptr::null_mut());
        }
        let mut data = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let mut n = 0u32;
            let ok = unsafe {
                ReadFile(
                    h,
                    chunk.as_mut_ptr(),
                    chunk.len() as u32,
                    &mut n,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || n == 0 {
                break;
            }
            data.extend_from_slice(&chunk[..n as usize]);
            if data.len() > 4 * 1024 * 1024 {
                break;
            }
        }
        unsafe {
            let _ = DisconnectNamedPipe(h);
            CloseHandle(h);
        }
        if data.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(&data);
        let paths: Vec<PathBuf> = text
            .split('\n')
            .filter(|s| !s.trim().is_empty())
            .map(|s| PathBuf::from(s))
            .filter(|p: &PathBuf| Path::new(p).exists())
            .collect();
        if !paths.is_empty() {
            let _ = tx.send(paths);
        }
    });
    rx
}