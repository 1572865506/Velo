//! Velo 资源管理器缩略图提供程序（IThumbnailProvider）。
//!
//! 为了与主程序共用全部解码能力（PDFium、stet EPS/AI、各种图片格式），
//! 这里只负责 COM 壳和取图调度：调用同目录的 `Velo.exe --thumb 输入 输出 BMP 尺寸`，
//! 再把生成的 32 位 BMP 转成 HBITMAP 返回给资源管理器。这样大 PDF 也能按需只渲染第一页。

#![allow(non_snake_case)]

use std::ffi::{c_void, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

type HRESULT = i32;
type BOOL = i32;
type DWORD = u32;
type UINT = u32;
type HANDLE = *mut c_void;
type HMODULE = *mut c_void;
type HBITMAP = *mut c_void;
type HDC = *mut c_void;

const S_OK: HRESULT = 0;
const S_FALSE: HRESULT = 1;
const E_FAIL: HRESULT = 0x8000_4005u32 as i32;
const E_NOINTERFACE: HRESULT = 0x8000_4002u32 as i32;
const E_INVALIDARG: HRESULT = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000Eu32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;

// 固定 CLSID，安装脚本里使用同一个值
// {A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}
const CLSID_VELO_THUMB: GUID = GUID {
    d1: 0xA7D3_B5F0,
    d2: 0x9C6E,
    d3: 0x4E3D,
    d4: [0x8A, 0x65, 0x1F, 0x2C, 0x3D, 0x4E, 0x5F, 0x60],
};

const IID_IUNKNOWN: GUID = GUID {
    d1: 0,
    d2: 0,
    d3: 0,
    d4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
};
const IID_ICLASS_FACTORY: GUID = GUID {
    d1: 1,
    d2: 0,
    d3: 0,
    d4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
};
const IID_IINIT_WITH_ITEM: GUID = GUID {
    d1: 0x7F73_BE3F,
    d2: 0xFB79,
    d3: 0x493C,
    d4: [0xA6, 0xC7, 0x7E, 0xE1, 0x4E, 0x24, 0x58, 0x41],
};
const IID_IINIT_WITH_FILE: GUID = GUID {
    d1: 0xB7D1_4566,
    d2: 0x0509,
    d3: 0x4CCE,
    d4: [0xA7, 0x1F, 0x0A, 0x55, 0x42, 0x33, 0xBD, 0x9B],
};
const IID_ITHUMBNAIL_PROVIDER: GUID = GUID {
    d1: 0xE357_FCCD,
    d2: 0xA995,
    d3: 0x4576,
    d4: [0xB0, 0x1F, 0x23, 0x46, 0x30, 0x15, 0x4E, 0x96],
};
const IID_IINIT_WITH_STREAM: GUID = GUID {
    d1: 0xB824_B49D,
    d2: 0x22AC,
    d3: 0x4161,
    d4: [0xAC, 0x8A, 0x99, 0x16, 0xE8, 0xFA, 0x3F, 0x7F],
};
const IID_IPERSIST_FILE: GUID = GUID {
    d1: 0x0000_010B,
    d2: 0x0000,
    d3: 0x0000,
    d4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

#[repr(C)]
struct STATSTG {
    pwcsName: *mut u16,
    type_: u32,
    cbSize: u64,
    mtime: u64,
    ctime: u64,
    atime: u64,
    grfMode: u32,
    grfLocksSupported: u32,
    clsid: GUID,
    grfStateBits: u32,
    reserved: u32,
}

#[repr(C)]
struct IPersistFileVtbl {
    qi: FnQI,
    add_ref: FnAddRef,
    release: FnRelease,
    get_class_id: *const c_void,
    is_dirty: *const c_void,
    load: *const c_void,
    save: *const c_void,
    save_completed: *const c_void,
    get_cur_file: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> HRESULT,
}

#[repr(C)]
struct IStreamVtbl {
    qi: FnQI,
    add_ref: *const c_void,
    release: *const c_void,
    read: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> HRESULT,
    write: *const c_void,
    seek: unsafe extern "system" fn(*mut c_void, i64, u32, *mut u64) -> HRESULT,
    set_size: *const c_void,
    copy_to: *const c_void,
    commit: *const c_void,
    revert: *const c_void,
    lock_region: *const c_void,
    unlock_region: *const c_void,
    stat: unsafe extern "system" fn(*mut c_void, *mut STATSTG, u32) -> HRESULT,
    clone: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct GUID {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

#[repr(C)]
struct STARTUPINFOW {
    cb: u32,
    lpReserved: *mut u16,
    lpDesktop: *mut u16,
    lpTitle: *mut u16,
    dwX: u32,
    dwY: u32,
    dwXSize: u32,
    dwYSize: u32,
    dwXCountChars: u32,
    dwYCountChars: u32,
    dwFillAttribute: u32,
    dwFlags: u32,
    wShowWindow: u16,
    cbReserved2: u16,
    lpReserved2: *mut u8,
    hStdInput: HANDLE,
    hStdOutput: HANDLE,
    hStdError: HANDLE,
}

#[repr(C)]
struct PROCESS_INFORMATION {
    hProcess: HANDLE,
    hThread: HANDLE,
    dwProcessId: u32,
    dwThreadId: u32,
}

#[repr(C)]
struct BITMAPINFOHEADER {
    biSize: u32,
    biWidth: i32,
    biHeight: i32,
    biPlanes: u16,
    biBitCount: u16,
    biCompression: u32,
    biSizeImage: u32,
    biXPelsPerMeter: i32,
    biYPelsPerMeter: i32,
    biClrUsed: u32,
    biClrImportant: u32,
}

#[repr(C)]
struct RGBQUAD {
    b: u8,
    g: u8,
    r: u8,
    a: u8,
}

#[repr(C)]
struct BITMAPINFO {
    bmiHeader: BITMAPINFOHEADER,
    bmiColors: [RGBQUAD; 1],
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleExW(flags: u32, name: *const u16, out: *mut HMODULE) -> BOOL;
    fn GetModuleFileNameW(h: HMODULE, buf: *mut u16, size: u32) -> u32;
    fn CreateProcessW(
        app: *const u16,
        cmd: *mut u16,
        pa: *mut c_void,
        ta: *mut c_void,
        inherit: BOOL,
        flags: u32,
        env: *mut c_void,
        cwd: *const u16,
        si: *mut STARTUPINFOW,
        pi: *mut PROCESS_INFORMATION,
    ) -> BOOL;
    fn WaitForSingleObject(h: HANDLE, ms: DWORD) -> DWORD;
    fn CloseHandle(h: HANDLE) -> BOOL;
    fn TerminateProcess(h: HANDLE, code: u32) -> BOOL;
    fn GetExitCodeProcess(h: HANDLE, code: *mut u32) -> BOOL;
    fn DeleteFileW(p: *const u16) -> BOOL;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateDIBSection(
        hdc: HDC,
        pbmi: *const BITMAPINFO,
        usage: UINT,
        bits: *mut *mut c_void,
        section: HANDLE,
        offset: u32,
    ) -> HBITMAP;
    fn CreateCompatibleDC(hdc: HDC) -> HDC;
    fn DeleteDC(hdc: HDC) -> BOOL;
}

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemFree(p: *const c_void);
}

// ---------- COM 接口表 ----------

type FnQI = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
type FnAddRef = unsafe extern "system" fn(*mut c_void) -> u32;
type FnRelease = unsafe extern "system" fn(*mut c_void) -> u32;
type FnInitItem = unsafe extern "system" fn(*mut c_void, *mut c_void, u32) -> HRESULT;
type FnInitFile = unsafe extern "system" fn(*mut c_void, *const u16, u32) -> HRESULT;
type FnInitStream = unsafe extern "system" fn(*mut c_void, *mut c_void, u32) -> HRESULT;
type FnGetThumb = unsafe extern "system" fn(*mut c_void, u32, *mut HBITMAP, *mut i32) -> HRESULT;
type FnCreateInstance = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnLockServer = unsafe extern "system" fn(*mut c_void, BOOL) -> HRESULT;

#[repr(C)]
struct IShellItemVtbl {
    qi: FnQI,
    add_ref: FnAddRef,
    release: FnRelease,
    bind_to_handler: *const c_void,
    get_parent: *const c_void,
    get_display_name: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u16) -> HRESULT,
}

#[repr(C)]
struct VtblUnk {
    qi: FnQI,
    add_ref: FnAddRef,
    release: FnRelease,
}

#[repr(C)]
struct VtblFactory {
    qi: FnQI,
    add_ref: FnAddRef,
    release: FnRelease,
    create: FnCreateInstance,
    lock: FnLockServer,
}

#[repr(C)]
struct VtblItem {
    qi: FnQI,
    add_ref: FnAddRef,
    release: FnRelease,
    init: FnInitItem,
}

#[repr(C)]
struct VtblFile {
    qi: FnQI,
    add_ref: FnAddRef,
    release: FnRelease,
    init: FnInitFile,
}

#[repr(C)]
struct VtblThumb {
    qi: FnQI,
    add_ref: FnAddRef,
    release: FnRelease,
    get: FnGetThumb,
}

#[repr(C)]
struct VtblStream {
    qi: FnQI,
    add_ref: FnAddRef,
    release: FnRelease,
    init: FnInitStream,
}

#[repr(C)]
struct Iface {
    vtbl: *const c_void,
    owner: *mut c_void,
}

#[repr(C)]
struct ThumbObj {
    unk: Iface,
    item: Iface,
    file: Iface,
    thumb: Iface,
    stream: Iface,
    refs: AtomicU32,
    path: Mutex<Option<Vec<u16>>>,
    temp_input: Mutex<Option<Vec<u16>>>,
}

#[repr(C)]
struct Factory {
    unk: Iface,
    refs: AtomicU32,
}

static OBJECTS: AtomicI32 = AtomicI32::new(0);
static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn dbg(msg: &str) {
    if std::env::var_os("VELO_THUMB_DEBUG").is_some() {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(std::env::temp_dir().join("velo_thumb_debug.log"))
        {
            use std::io::Write;
            let _ = writeln!(f, "{}", msg);
        }
    }
}

unsafe fn thumb_from(this: *mut c_void) -> *mut ThumbObj {
    let iface = &*(this as *const Iface);
    iface.owner as *mut ThumbObj
}

unsafe fn factory_from(this: *mut c_void) -> *mut Factory {
    let iface = &*(this as *const Iface);
    iface.owner as *mut Factory
}

// ---------- ThumbObj / 接口实现 ----------

unsafe extern "system" fn thumb_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    *ppv = ptr::null_mut();
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let obj = thumb_from(this);
    let r = *riid;
    dbg(&format!(
        "thumb_qi d1={:08X} d2={:04X} d3={:04X} d4={:02X?}",
        r.d1, r.d2, r.d3, r.d4
    ));
    let target: *mut Iface = if r == IID_IUNKNOWN {
        &mut (*obj).unk
    } else if r == IID_IINIT_WITH_ITEM {
        &mut (*obj).item
    } else if r == IID_IINIT_WITH_FILE {
        &mut (*obj).file
    } else if r == IID_ITHUMBNAIL_PROVIDER {
        &mut (*obj).thumb
    } else if r == IID_IINIT_WITH_STREAM {
        &mut (*obj).stream
    } else {
        return E_NOINTERFACE;
    };
    *ppv = target as *mut c_void;
    (*obj).refs.fetch_add(1, Ordering::Relaxed);
    S_OK
}

unsafe extern "system" fn thumb_add_ref(this: *mut c_void) -> u32 {
    let obj = thumb_from(this);
    (*obj).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn thumb_release(this: *mut c_void) -> u32 {
    let obj = thumb_from(this);
    let n = (*obj).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        OBJECTS.fetch_sub(1, Ordering::Relaxed);
        drop(Box::from_raw(obj));
    }
    n
}

unsafe extern "system" fn init_with_item(
    this: *mut c_void,
    psi: *mut c_void,
    _grf: u32,
) -> HRESULT {
    if psi.is_null() {
        return E_INVALIDARG;
    }
    let vtbl = *(psi as *const *const IShellItemVtbl);
    if vtbl.is_null() {
        return E_FAIL;
    }
    let mut p: *mut u16 = ptr::null_mut();
    // SIGDN_FILESYSPATH = 0x80058000
    let hr = ((*vtbl).get_display_name)(psi, 0x8005_8000, &mut p);
    if hr < 0 {
        return hr;
    }
    if p.is_null() {
        return E_FAIL;
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    let wide = std::slice::from_raw_parts(p, len).to_vec();
    CoTaskMemFree(p as *const c_void);
    dbg(&format!("init_with_item len={}", len));
    let obj = thumb_from(this);
    *(*obj).path.lock().unwrap() = Some(wide);
    S_OK
}

unsafe extern "system" fn init_with_file(
    this: *mut c_void,
    psz: *const u16,
    _grf: u32,
) -> HRESULT {
    if psz.is_null() {
        return E_INVALIDARG;
    }
    let mut len = 0usize;
    while *psz.add(len) != 0 {
        len += 1;
    }
    let wide = std::slice::from_raw_parts(psz, len).to_vec();
    let obj = thumb_from(this);
    *(*obj).path.lock().unwrap() = Some(wide);
    S_OK
}

unsafe extern "system" fn init_with_stream(
    this: *mut c_void,
    stream: *mut c_void,
    _grf: u32,
) -> HRESULT {
    if stream.is_null() {
        return E_INVALIDARG;
    }
    let vtbl = *(stream as *const *const IStreamVtbl);
    if vtbl.is_null() {
        return E_FAIL;
    }
    let mut st: STATSTG = std::mem::zeroed();
    let hr = ((*vtbl).stat)(stream, &mut st, 0);
    let mut wide: Vec<u16> = Vec::new();
    if hr >= 0 && !st.pwcsName.is_null() {
        let mut len = 0usize;
        while *st.pwcsName.add(len) != 0 {
            len += 1;
        }
        if len > 0 {
            wide = std::slice::from_raw_parts(st.pwcsName, len).to_vec();
        }
        CoTaskMemFree(st.pwcsName as *const c_void);
    }
    dbg(&format!("init_with_stream hr={:#X} name_len={}", hr, wide.len()));
    // 尝试从流对象拿到完整文件路径（部分 IStream 实现支持 IPersistFile）
    let mut pf: *mut c_void = ptr::null_mut();
    let hr_pf = ((*vtbl).qi)(stream, &IID_IPERSIST_FILE, &mut pf);
    dbg(&format!("stream QI IPersistFile hr={:#X} ptr={:?}", hr_pf, pf));
    if hr_pf >= 0 && !pf.is_null() {
        let pfv = *(pf as *const *const IPersistFileVtbl);
        if !pfv.is_null() {
            let mut p: *mut u16 = ptr::null_mut();
            let hrg = ((*pfv).get_cur_file)(pf, &mut p);
            dbg(&format!("GetCurFile hr={:#X}", hrg));
            if hrg >= 0 && !p.is_null() {
                let mut len = 0usize;
                while *p.add(len) != 0 {
                    len += 1;
                }
                if len > 0 {
                    wide = std::slice::from_raw_parts(p, len).to_vec();
                }
                CoTaskMemFree(p as *const c_void);
            }
        }
        // 释放 QI 得到的引用
        ((*pfv).release)(pf);
    }
    if !wide.is_empty() {
        let p = PathBuf::from(OsString::from_wide(&wide));
        if p.is_file() {
            let obj = thumb_from(this);
            *(*obj).path.lock().unwrap() = Some(wide);
            return S_OK;
        }
    }
    // 回退：流没有暴露完整文件路径（Shell 只给文件名），把内容流式复制到临时文件再交给 Velo.exe
    let _ = ((*vtbl).seek)(stream, 0, 0, ptr::null_mut());
    let mut buf = vec![0u8; 1024 * 1024];
    let mut first_len = 0usize;
    {
        let mut read = 0u32;
        let r = ((*vtbl).read)(
            stream,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as u32,
            &mut read,
        );
        if r < 0 || read == 0 {
            return E_FAIL;
        }
        first_len = read as usize;
    }
    let name_ext = if !wide.is_empty() {
        Path::new(&OsString::from_wide(&wide))
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
    } else {
        None
    };
    let head = &buf[..first_len.min(16)];
    let ext = match name_ext.as_deref() {
        Some(e) if !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()) => e.to_string(),
        _ if head.starts_with(b"%PDF-") => "pdf".to_string(),
        _ if head.starts_with(b"%!PS") => "eps".to_string(),
        _ => "bin".to_string(),
    };
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = std::env::temp_dir().join(format!(
        "velo_thumb_src_{}_{}.{}",
        std::process::id(),
        seq,
        ext
    ));
    let file = match std::fs::File::create(&temp) {
        Ok(f) => f,
        Err(_) => return E_FAIL,
    };
    let mut writer = std::io::BufWriter::with_capacity(1024 * 1024, file);
    let mut total: u64 = 0;
    let mut write_failed = false;
    if std::io::Write::write_all(&mut writer, &buf[..first_len]).is_err() {
        write_failed = true;
    }
    total += first_len as u64;
    while !write_failed {
        let mut read = 0u32;
        let r = ((*vtbl).read)(
            stream,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as u32,
            &mut read,
        );
        if r < 0 {
            write_failed = true;
            break;
        }
        if read == 0 {
            break;
        }
        if std::io::Write::write_all(&mut writer, &buf[..read as usize]).is_err() {
            write_failed = true;
            break;
        }
        total += read as u64;
    }
    if !write_failed && std::io::Write::flush(&mut writer).is_err() {
        write_failed = true;
    }
    drop(writer);
    dbg(&format!(
        "init_with_stream stream_copy total={} ext={} temp={:?}",
        total, ext, temp
    ));
    if write_failed || total == 0 {
        let _ = std::fs::remove_file(&temp);
        return E_FAIL;
    }
    let temp_wide = to_wide(temp.as_os_str());
    let obj = thumb_from(this);
    *(*obj).path.lock().unwrap() = Some(temp_wide.clone());
    *(*obj).temp_input.lock().unwrap() = Some(temp_wide);
    S_OK
}

unsafe extern "system" fn get_thumbnail(
    this: *mut c_void,
    cx: u32,
    phbmp: *mut HBITMAP,
    palpha: *mut i32,
) -> HRESULT {
    if phbmp.is_null() {
        return E_INVALIDARG;
    }
    *phbmp = ptr::null_mut();
    if !palpha.is_null() {
        *palpha = 1; // WTSAT_RGB
    }
    let obj = thumb_from(this);
    let input_wide = match (*obj).path.lock().unwrap().clone() {
        Some(p) if !p.is_empty() => p,
        _ => return E_FAIL,
    };
    let max_px = cx.clamp(128, 768);
    dbg(&format!("get_thumbnail cx={} path_len={}", cx, input_wide.len()));
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = std::env::temp_dir().join(format!("velo_thumb_{}_{}.bmp", std::process::id(), seq));
    let temp_wide = to_wide(temp.as_os_str());

    let result = render_with_velo(&input_wide, &temp, &temp_wide, max_px);
    dbg(&format!("render_with_velo ok={}", result.is_ok()));
    let debug = std::env::var_os("VELO_THUMB_DEBUG").is_some();
    if !debug {
        let _ = DeleteFileW(temp_wide.as_ptr());
        if let Some(tmp) = (*obj).temp_input.lock().unwrap().take() {
            let _ = DeleteFileW(tmp.as_ptr());
        }
    }
    match result {
        Ok(hbm) => {
            *phbmp = hbm;
            S_OK
        }
        Err(_) => E_FAIL,
    }
}

// ---------- IClassFactory ----------

unsafe extern "system" fn factory_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    *ppv = ptr::null_mut();
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let factory = factory_from(this);
    let r = *riid;
    if r == IID_IUNKNOWN || r == IID_ICLASS_FACTORY {
        *ppv = &mut (*factory).unk as *mut Iface as *mut c_void;
        (*factory).refs.fetch_add(1, Ordering::Relaxed);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn factory_add_ref(this: *mut c_void) -> u32 {
    let f = factory_from(this);
    (*f).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn factory_release(this: *mut c_void) -> u32 {
    let f = factory_from(this);
    let n = (*f).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        OBJECTS.fetch_sub(1, Ordering::Relaxed);
        drop(Box::from_raw(f));
    }
    n
}

unsafe extern "system" fn factory_create(
    this: *mut c_void,
    outer: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    *ppv = ptr::null_mut();
    let r = *riid;
    dbg(&format!(
        "factory_create riid d1={:08X} d2={:04X} d3={:04X} d4={:02X?}",
        r.d1, r.d2, r.d3, r.d4
    ));
    let is_supported = r == IID_IUNKNOWN
        || r == IID_IINIT_WITH_ITEM
        || r == IID_IINIT_WITH_FILE
        || r == IID_IINIT_WITH_STREAM
        || r == IID_ITHUMBNAIL_PROVIDER;
    if !is_supported {
        dbg("factory_create -> E_NOINTERFACE");
        return E_NOINTERFACE;
    }
    let _ = factory_from(this);
    let mut obj = Box::new(ThumbObj {
        unk: Iface {
            vtbl: ptr::null(),
            owner: ptr::null_mut(),
        },
        item: Iface {
            vtbl: ptr::null(),
            owner: ptr::null_mut(),
        },
        file: Iface {
            vtbl: ptr::null(),
            owner: ptr::null_mut(),
        },
        thumb: Iface {
            vtbl: ptr::null(),
            owner: ptr::null_mut(),
        },
        stream: Iface {
            vtbl: ptr::null(),
            owner: ptr::null_mut(),
        },
        refs: AtomicU32::new(1),
        path: Mutex::new(None),
        temp_input: Mutex::new(None),
    });
    let raw: *mut ThumbObj = &mut *obj;
    obj.unk = Iface {
        vtbl: &THUMB_UNK_VTBL as *const VtblUnk as *const c_void,
        owner: raw as *mut c_void,
    };
    obj.item = Iface {
        vtbl: &THUMB_ITEM_VTBL as *const VtblItem as *const c_void,
        owner: raw as *mut c_void,
    };
    obj.file = Iface {
        vtbl: &THUMB_FILE_VTBL as *const VtblFile as *const c_void,
        owner: raw as *mut c_void,
    };
    obj.thumb = Iface {
        vtbl: &THUMB_VTBL as *const VtblThumb as *const c_void,
        owner: raw as *mut c_void,
    };
    obj.stream = Iface {
        vtbl: &THUMB_STREAM_VTBL as *const VtblStream as *const c_void,
        owner: raw as *mut c_void,
    };
    // 设置完子接口表头后再放进堆里保持地址不变
    let raw = Box::into_raw(obj);
    OBJECTS.fetch_add(1, Ordering::Relaxed);
    let target: *mut Iface = if r == IID_IUNKNOWN {
        &mut (*raw).unk
    } else if r == IID_IINIT_WITH_ITEM {
        &mut (*raw).item
    } else if r == IID_IINIT_WITH_FILE {
        &mut (*raw).file
    } else if r == IID_IINIT_WITH_STREAM {
        &mut (*raw).stream
    } else {
        &mut (*raw).thumb
    };
    *ppv = target as *mut c_void;
    S_OK
}

unsafe extern "system" fn factory_lock(_this: *mut c_void, lock: BOOL) -> HRESULT {
    if lock != 0 {
        OBJECTS.fetch_add(1, Ordering::Relaxed);
    } else {
        OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
    S_OK
}

static THUMB_UNK_VTBL: VtblUnk = VtblUnk {
    qi: thumb_qi,
    add_ref: thumb_add_ref,
    release: thumb_release,
};
static THUMB_ITEM_VTBL: VtblItem = VtblItem {
    qi: thumb_qi,
    add_ref: thumb_add_ref,
    release: thumb_release,
    init: init_with_item,
};
static THUMB_FILE_VTBL: VtblFile = VtblFile {
    qi: thumb_qi,
    add_ref: thumb_add_ref,
    release: thumb_release,
    init: init_with_file,
};
static THUMB_VTBL: VtblThumb = VtblThumb {
    qi: thumb_qi,
    add_ref: thumb_add_ref,
    release: thumb_release,
    get: get_thumbnail,
};
static THUMB_STREAM_VTBL: VtblStream = VtblStream {
    qi: thumb_qi,
    add_ref: thumb_add_ref,
    release: thumb_release,
    init: init_with_stream,
};
static FACTORY_VTBL: VtblFactory = VtblFactory {
    qi: factory_qi,
    add_ref: factory_add_ref,
    release: factory_release,
    create: factory_create,
    lock: factory_lock,
};

// ---------- DLL 导出 ----------

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    *ppv = ptr::null_mut();
    if *rclsid != CLSID_VELO_THUMB {
        return E_NOINTERFACE; // CLASS_E_CLASSNOTAVAILABLE 亦可
    }
    dbg(&format!(
        "DllGetClassObject riid={:08X}-{:04X}-{:04X}",
        riid.as_ref().unwrap().d1,
        riid.as_ref().unwrap().d2,
        riid.as_ref().unwrap().d3
    ));
    if *riid != IID_IUNKNOWN && *riid != IID_ICLASS_FACTORY {
        return E_NOINTERFACE;
    }
    let mut factory = Box::new(Factory {
        unk: Iface {
            vtbl: ptr::null(),
            owner: ptr::null_mut(),
        },
        refs: AtomicU32::new(1),
    });
    let raw: *mut Factory = &mut *factory;
    factory.unk = Iface {
        vtbl: &FACTORY_VTBL as *const VtblFactory as *const c_void,
        owner: raw as *mut c_void,
    };
    let raw = Box::into_raw(factory);
    OBJECTS.fetch_add(1, Ordering::Relaxed);
    *ppv = &mut (*raw).unk as *mut Iface as *mut c_void;
    S_OK
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if OBJECTS.load(Ordering::Relaxed) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

// ---------- 调用 Velo.exe 渲染缩略图 ----------

fn to_wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn push_quoted(cmd: &mut Vec<u16>, s: &std::ffi::OsStr) {
    cmd.push(b'"' as u16);
    cmd.extend(s.encode_wide());
    cmd.push(b'"' as u16);
}

fn velo_exe_path() -> Option<PathBuf> {
    let mut hmod: HMODULE = ptr::null_mut();
    let addr = DllGetClassObject as *const () as *const u16;
    let ok = unsafe { GetModuleHandleExW(0x6, addr, &mut hmod) };
    if ok == 0 || hmod.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 32768];
    let n = unsafe { GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize >= buf.len() {
        return None;
    }
    let dll = PathBuf::from(OsString::from_wide(&buf[..n as usize]));
    let dir = dll.parent()?;
    let exe = dir.join("Velo.exe");
    if exe.exists() {
        Some(exe)
    } else {
        None
    }
}

unsafe fn render_with_velo(
    input_wide: &[u16],
    temp: &Path,
    temp_wide: &[u16],
    max_px: u32,
) -> Result<HBITMAP, ()> {
    let velo = velo_exe_path().ok_or(())?;
    let velo_wide = to_wide(velo.as_os_str());
    let mut cmd: Vec<u16> = Vec::new();
    push_quoted(&mut cmd, velo.as_os_str());
    cmd.extend(" --thumb ".encode_utf16());
    cmd.push(b'"' as u16);
    for &c in input_wide.iter() {
        if c == 0 {
            break;
        }
        cmd.push(c);
    }
    cmd.push(b'"' as u16);
    cmd.push(b' ' as u16);
    push_quoted(&mut cmd, temp.as_os_str());
    cmd.push(b' ' as u16);
    cmd.extend(max_px.to_string().encode_utf16());
    cmd.push(0);

    let mut si: STARTUPINFOW = std::mem::zeroed();
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    si.dwFlags = 1; // STARTF_USESHOWWINDOW
    si.wShowWindow = 0; // SW_HIDE
    let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
    let ok = CreateProcessW(
        velo_wide.as_ptr(),
        cmd.as_mut_ptr(),
        ptr::null_mut(),
        ptr::null_mut(),
        0,
        0x0800_0000, // CREATE_NO_WINDOW
        ptr::null_mut(),
        ptr::null(),
        &mut si,
        &mut pi,
    );
    if ok == 0 {
        return Err(());
    }
    let wait = WaitForSingleObject(pi.hProcess, 15_000);
    let mut exit_code: u32 = 0;
    if wait == 0 {
        let _ = GetExitCodeProcess(pi.hProcess, &mut exit_code);
    }
    if wait != 0 {
        let _ = TerminateProcess(pi.hProcess, 1);
    }
    let _ = CloseHandle(pi.hThread);
    let _ = CloseHandle(pi.hProcess);
    dbg(&format!("process wait={} exit={}", wait, exit_code));
    if wait != 0 {
        return Err(());
    }
    let _ = temp_wide;
    let r = load_bmp_as_hbitmap(temp);
    dbg(&format!(
        "load_bmp ok={} exists={} size={:?}",
        r.is_ok(),
        temp.exists(),
        std::fs::metadata(temp).map(|m| m.len()).ok()
    ));
    r
}

fn load_bmp_as_hbitmap(path: &Path) -> Result<HBITMAP, ()> {
    let data = std::fs::read(path).map_err(|_| ())?;
    if data.len() < 54 || &data[0..2] != b"BM" {
        return Err(());
    }
    let off = u32::from_le_bytes([data[10], data[11], data[12], data[13]]) as usize;
    let dib = u32::from_le_bytes([data[14], data[15], data[16], data[17]]);
    let w = i32::from_le_bytes([data[18], data[19], data[20], data[21]]);
    let h_signed = i32::from_le_bytes([data[22], data[23], data[24], data[25]]);
    let bpp = u16::from_le_bytes([data[28], data[29]]);
    if dib < 40 || w <= 0 || w > 8192 || h_signed == 0 || bpp != 32 {
        return Err(());
    }
    let top_down = h_signed < 0;
    let h = h_signed.unsigned_abs();
    if h > 8192 {
        return Err(());
    }
    let need = (w as usize)
        .checked_mul(h as usize)
        .and_then(|v| v.checked_mul(4))
        .ok_or(())?;
    let src = data.get(off..off.checked_add(need).ok_or(())?).ok_or(())?;

    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -(h as i32);
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = 0; // BI_RGB
    bmi.bmiHeader.biSizeImage = need as u32;
    let hdc = unsafe { CreateCompatibleDC(ptr::null_mut()) };
    let mut bits: *mut c_void = ptr::null_mut();
    let hbm = unsafe {
        CreateDIBSection(
            hdc,
            &bmi,
            0, // DIB_RGB_COLORS
            &mut bits,
            ptr::null_mut(),
            0,
        )
    };
    if !hdc.is_null() {
        unsafe {
            DeleteDC(hdc);
        }
    }
    if hbm.is_null() || bits.is_null() {
        return Err(());
    }
    unsafe {
        if top_down {
            ptr::copy_nonoverlapping(src.as_ptr(), bits as *mut u8, need);
        } else {
            let row = w as usize * 4;
            for y in 0..h as usize {
                let sy = h as usize - 1 - y;
                ptr::copy_nonoverlapping(
                    src.as_ptr().add(sy * row),
                    (bits as *mut u8).add(y * row),
                    row,
                );
            }
        }
    }
    Ok(hbm)
}

// 避免未使用常量告警（保留供调试）
#[allow(dead_code)]
const _: HRESULT = E_OUTOFMEMORY;