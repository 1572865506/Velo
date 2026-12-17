//! 轻量在线翻译：调用 MyMemory 公共翻译接口，按行并发翻译。
//!
//! 不引入额外依赖、不增加安装包体积；网络不可用或额度用尽时由界面提示，
//! 失败的行保留原文，避免整页无法显示。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// 支持的目标语言（代码, 显示名称）
pub const LANGUAGES: &[(&str, &str)] = &[
    ("zh-CN", "中文"),
    ("en", "English"),
    ("ja", "日本語"),
    ("ko", "한국어"),
];

pub fn lang_label(code: &str) -> &'static str {
    LANGUAGES
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, name)| *name)
        .unwrap_or("中文")
}

/// 粗略判断 OCR 文本的主要语言，用来选择默认译文语言和接口的 source 参数。
pub fn detect_language(text: &str) -> &'static str {
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut cjk = 0usize;
    let mut latin = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        let c = ch as u32;
        if (0x3040..=0x30ff).contains(&c) || (0x31f0..=0x31ff).contains(&c) {
            kana += 1;
        } else if (0xac00..=0xd7af).contains(&c) || (0x1100..=0x11ff).contains(&c) {
            hangul += 1;
        } else if (0x4e00..=0x9fff).contains(&c) || (0x3400..=0x4dbf).contains(&c) {
            cjk += 1;
        } else if ch.is_ascii_alphabetic() {
            latin += 1;
        } else if ch.is_alphabetic() {
            other += 1;
        }
    }
    if kana >= 2 || (kana > 0 && kana * 3 >= cjk) {
        "ja"
    } else if hangul > 0 && hangul >= cjk && hangul * 2 >= latin {
        "ko"
    } else if (cjk as f32) >= (latin as f32) * 0.35 && cjk > 0 {
        "zh-CN"
    } else if other > latin && other > cjk {
        "en"
    } else {
        "en"
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
    out
}

fn decode_entities(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// 单行太长时按空格/标点切成不超过约 450 字节的片段，避免超出接口 URL 长度限制。
fn split_chunks(text: &str, max_bytes: usize) -> Vec<String> {
    if text.len() <= max_bytes {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if cur.len() + ch.len_utf8() > max_bytes && !cur.is_empty() {
            // 尽量在最近的空白或标点处断开
            let break_pos = cur
                .char_indices()
                .rev()
                .take_while(|(i, _)| cur.len() - *i < 60)
                .find(|(_, c)| c.is_whitespace() || matches!(c, ',' | '.' | ';' | '，' | '。' | '；'))
                .map(|(i, c)| i + c.len_utf8());
            if let Some(adv) = break_pos {
                let rest = cur.split_off(adv);
                if !cur.trim().is_empty() {
                    chunks.push(cur.trim().to_string());
                }
                cur = rest;
            } else {
                chunks.push(cur.trim().to_string());
                cur.clear();
            }
        }
        cur.push(ch);
    }
    if !cur.trim().is_empty() {
        chunks.push(cur.trim().to_string());
    }
    chunks
}

fn needs_translation(s: &str) -> bool {
    s.chars().any(|c| c.is_alphabetic() || !c.is_ascii())
}

fn translate_chunk(text: &str, src: &str, target: &str) -> Result<String, String> {
    let url = format!(
        "https://api.mymemory.translated.net/get?q={}&langpair={}%7C{}",
        percent_encode(text),
        percent_encode(src),
        percent_encode(target)
    );
    let body = crate::update::http_get_text_limited(&url, 256 * 1024)?;
    let val: serde_json::Value =
        serde_json::from_str(&body).map_err(|_| "翻译服务返回的数据格式异常".to_string())?;
    let status_ok = val
        .get("responseStatus")
        .map(|v| v.as_i64() == Some(200) || v.as_str() == Some("200"))
        .unwrap_or(false);
    if !status_ok {
        let detail = val
            .get("responseDetails")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let status = val
            .get("responseStatus")
            .map(|v| v.to_string())
            .unwrap_or_else(|| "未知错误".to_string());
        if val.get("quotaFinished").and_then(|v| v.as_bool()) == Some(true)
            || detail.contains("FREE TRANSLATIONS")
        {
            return Err("今日免费翻译额度已用完，请明天再试".to_string());
        }
        return Err(if detail.is_empty() {
            format!("翻译服务返回错误（{status}）")
        } else {
            format!("翻译服务返回错误：{detail}")
        });
    }
    if val.get("quotaFinished").and_then(|v| v.as_bool()) == Some(true) {
        return Err("今日免费翻译额度已用完，请明天再试".to_string());
    }
    let translated = val
        .get("responseData")
        .and_then(|v| v.get("translatedText"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "翻译结果为空".to_string())?
        .trim()
        .to_string();
    if translated.is_empty() {
        return Err("翻译结果为空".to_string());
    }
    if translated.starts_with("MYMEMORY WARNING") {
        return Err("今日免费翻译额度已用完，请明天再试".to_string());
    }
    if translated.to_ascii_lowercase().contains("please select two distinct languages") {
        return Err("源语言与目标语言相同".to_string());
    }
    Ok(decode_entities(&translated).trim().to_string())
}

fn translate_line(text: &str, src: &str, target: &str, cancel: &AtomicBool) -> Result<String, String> {
    if text.trim().is_empty() || !needs_translation(text) || src == target {
        return Ok(text.to_string());
    }
    let mut out = String::new();
    for chunk in split_chunks(text.trim(), 450) {
        if cancel.load(Ordering::SeqCst) {
            return Err("已取消".to_string());
        }
        let mut last_err = String::new();
        let mut ok = None;
        for attempt in 0..3 {
            if cancel.load(Ordering::SeqCst) {
                return Err("已取消".to_string());
            }
            match translate_chunk(&chunk, src, target) {
                Ok(t) => {
                    ok = Some(t);
                    break;
                }
                Err(e) => {
                    let quota = e.contains("额度") || e.contains("相同");
                    last_err = e;
                    if quota || attempt == 2 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(350 * (attempt as u64 + 1)));
                }
            }
        }
        match ok {
            Some(t) => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
                out.push_str(&t);
            }
            None => return Err(last_err),
        }
    }
    Ok(out)
}

#[derive(Clone)]
pub struct TranslateOutcome {
    pub lines: Vec<String>,
    pub failed: usize,
    pub first_error: Option<String>,
}

/// 按行翻译 OCR 文本。失败的行回退为原文，并在 outcome 中报告失败数量。
pub fn translate_lines(
    lines: &[String],
    target: &str,
    cancel: &AtomicBool,
) -> Result<TranslateOutcome, String> {
    let joined = lines.join("\n");
    let src = detect_language(&joined);
    if src == target || lines.is_empty() {
        return Ok(TranslateOutcome {
            lines: lines.to_vec(),
            failed: 0,
            first_error: None,
        });
    }
    let mut jobs: VecDeque<(usize, String)> = VecDeque::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if !t.is_empty() && needs_translation(t) {
            jobs.push_back((i, t.to_string()));
        }
    }
    if jobs.is_empty() {
        return Ok(TranslateOutcome {
            lines: lines.to_vec(),
            failed: 0,
            first_error: None,
        });
    }
    let total_jobs = jobs.len();
    let queue = Mutex::new(jobs);
    let results: Vec<Mutex<Option<Result<String, String>>>> =
        (0..lines.len()).map(|_| Mutex::new(None)).collect();
    let workers = total_jobs.min(4).max(1);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let job = {
                    let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                    q.pop_front()
                };
                let Some((idx, text)) = job else { break };
                if cancel.load(Ordering::SeqCst) {
                    if let Ok(mut slot) = results[idx].lock() {
                        *slot = Some(Err("已取消".to_string()));
                    }
                    continue;
                }
                let res = translate_line(&text, src, target, cancel);
                let mut slot = results[idx].lock().unwrap_or_else(|e| e.into_inner());
                *slot = Some(res);
            });
        }
    });
    if cancel.load(Ordering::SeqCst) {
        return Err("已取消翻译".to_string());
    }
    let mut out = lines.to_vec();
    let mut failed = 0usize;
    let mut first_error = None;
    for (i, slot) in results.into_iter().enumerate() {
        if let Some(res) = slot.into_inner().unwrap_or_else(|e| e.into_inner()) {
            match res {
                Ok(t) if !t.trim().is_empty() => out[i] = t,
                Ok(_) => {}
                Err(e) => {
                    failed += 1;
                    if first_error.is_none() {
                        first_error = Some(e);
                    }
                }
            }
        }
    }
    if failed >= total_jobs {
        return Err(first_error.unwrap_or_else(|| "翻译失败".to_string()));
    }
    Ok(TranslateOutcome {
        lines: out,
        failed,
        first_error,
    })
}