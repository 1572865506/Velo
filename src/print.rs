//! Windows 打印：弹出系统打印对话框，把页 PNG 通过 GDI 适配纸张可打印区域输出。

#[cfg(windows)]
pub fn print_pages<F>(
    hwnd: Option<*mut core::ffi::c_void>,
    doc_title: &str,
    page_count: usize,
    get_png: F,
) -> Result<bool, String>
where
    F: Fn(usize) -> Result<Vec<u8>, String>,
{
    use core::ffi::c_void;
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteDC,
        GetDeviceCaps, HORZRES, StretchDIBits, VERTRES,
    };
    use windows_sys::Win32::Storage::Xps::{DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
    use windows_sys::Win32::UI::Controls::Dialogs::{
        PD_NOPAGENUMS, PD_NOSELECTION, PD_RETURNDC, PD_SELECTION, PrintDlgW, PRINTDLGW,
    };

    if page_count == 0 {
        return Err("没有可打印的页面".to_string());
    }

    let mut pd: PRINTDLGW = unsafe { std::mem::zeroed() };
    pd.lStructSize = size_of::<PRINTDLGW>() as u32;
    pd.hwndOwner = hwnd.unwrap_or(std::ptr::null_mut()) as _;
    pd.Flags = PD_RETURNDC
        | PD_NOSELECTION
        | 0x0004_0000; // PD_USEDEVMODECOPIESANDCOLLATE：份数 / 逐份交给驱动处理
    if page_count > 1 {
        pd.nFromPage = 1;
        pd.nToPage = page_count as u16;
        pd.nMinPage = 1;
        pd.nMaxPage = page_count as u16;
    } else {
        pd.Flags |= PD_NOPAGENUMS;
    }
    pd.nCopies = 1;

    let ok = unsafe { PrintDlgW(&mut pd) };
    if ok == 0 {
        // 用户取消
        return Ok(false);
    }

    let hdc = pd.hDC;
    if hdc.is_null() {
        unsafe {
            if !pd.hDevMode.is_null() {
                GlobalFree(pd.hDevMode);
            }
            if !pd.hDevNames.is_null() {
                GlobalFree(pd.hDevNames);
            }
        }
        return Err("没有获取到打印机设备上下文".to_string());
    }

    // 解析页码范围：对话框选中「页码范围」时只打印区间，否则打印全部
    let range: Vec<usize> = if page_count > 1 && (pd.Flags & PD_SELECTION) != 0 {
        let from = (pd.nFromPage.max(1) as usize).min(page_count);
        let to = (pd.nToPage as usize).clamp(from, page_count);
        (from..=to).collect()
    } else if page_count > 1 {
        (1..=page_count).collect()
    } else {
        vec![1]
    };

    let result = (|| -> Result<(), String> {
        let printable_w = unsafe { GetDeviceCaps(hdc, HORZRES as i32) };
        let printable_h = unsafe { GetDeviceCaps(hdc, VERTRES as i32) };
        if printable_w <= 0 || printable_h <= 0 {
            return Err("打印机报告的可打印区域无效".to_string());
        }

        let title_wide: Vec<u16> = doc_title
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let di = DOCINFOW {
            cbSize: size_of::<DOCINFOW>() as i32,
            lpszDocName: title_wide.as_ptr(),
            lpszOutput: std::ptr::null(),
            lpszDatatype: std::ptr::null(),
            fwType: 0,
        };
        if unsafe { StartDocW(hdc, &di) } <= 0 {
            return Err("无法开始打印任务，请检查打印机是否在线".to_string());
        }

        let mut job_err: Option<String> = None;
        'job: for page_no in range {
            let png = match get_png(page_no - 1) {
                Ok(p) => p,
                Err(e) => {
                    job_err = Some(e);
                    break 'job;
                }
            };
            let img = crate::pdf::decode_png_rgba(&png)?;
            let (iw, ih) = (img.width() as i32, img.height() as i32);
            if iw == 0 || ih == 0 {
                continue;
            }
            // 适配可打印区域并居中（不裁切，保持宽高比）
            let scale = (printable_w as f64 / iw as f64)
                .min(printable_h as f64 / ih as f64)
                .max(0.0001);
            let dw = ((iw as f64 * scale).round() as i32).max(1);
            let dh = ((ih as f64 * scale).round() as i32).max(1);
            let x = (printable_w - dw) / 2;
            let y = (printable_h - dh) / 2;

            // GDI 32bpp BI_RGB 期待 BGRA，按行翻转成自顶向下（biHeight 为负）
            let rgba = img.as_raw();
            let mut bgra = vec![0u8; (iw as usize) * (ih as usize) * 4];
            for i in (0..rgba.len()).step_by(4) {
                bgra[i] = rgba[i + 2];
                bgra[i + 1] = rgba[i + 1];
                bgra[i + 2] = rgba[i];
                bgra[i + 3] = 255;
            }

            let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: iw,
                biHeight: -ih, // 负数表示自顶向下
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };

            if unsafe { StartPage(hdc) } <= 0 {
                job_err = Some("无法开始打印页".to_string());
                break 'job;
            }
            let copied = unsafe {
                StretchDIBits(
                    hdc,
                    x,
                    y,
                    dw,
                    dh,
                    0,
                    0,
                    iw,
                    ih,
                    bgra.as_ptr() as *const c_void,
                    &bmi,
                    DIB_RGB_COLORS,
                    0x00CC_0020, // SRCCOPY
                )
            };
            unsafe {
                EndPage(hdc);
            }
            if copied <= 0 {
                job_err = Some("向打印机发送页面数据失败".to_string());
                break 'job;
            }
        }
        unsafe {
            EndDoc(hdc);
        }
        match job_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    })();

    unsafe {
        DeleteDC(hdc);
        if !pd.hDevMode.is_null() {
            GlobalFree(pd.hDevMode);
        }
        if !pd.hDevNames.is_null() {
            GlobalFree(pd.hDevNames);
        }
    }
    result?;
    Ok(true)
}

#[cfg(not(windows))]
pub fn print_pages<F>(
    _hwnd: Option<*mut core::ffi::c_void>,
    _doc_title: &str,
    _page_count: usize,
    _get_png: F,
) -> Result<bool, String>
where
    F: Fn(usize) -> Result<Vec<u8>, String>,
{
    Err("当前系统暂不支持直接打印".to_string())
}
