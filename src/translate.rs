//! 轻量在线翻译：调用 MyMemory 公共翻译接口，按行并发翻译。
//!
//! 不引入额外依赖、不增加安装包体积；网络不可用或额度用尽时由界面提示，
//! 失败的行保留原文，避免整页无法显示。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// 一种目标语言：`code` 为接口语言码，`name` 为中文名，`native` 为本地名称（菜单展示用）
pub struct Lang {
    pub code: &'static str,
    pub name: &'static str,
    pub native: &'static str,
}

impl Lang {
    /// 右键菜单里的显示文案：中文名 + 本地名称，如「法语  Français」
    pub fn label(&self) -> String {
        if self.native.is_empty() || self.native == self.name {
            self.name.to_string()
        } else {
            format!("{}  {}", self.name, self.native)
        }
    }
}

/// 常用语种（右键「翻译」子菜单顶部直接列出）
pub const COMMON_LANGUAGES: &[Lang] = &[
    Lang { code: "zh-CN", name: "简体中文", native: "" },
    Lang { code: "zh-TW", name: "繁體中文", native: "" },
    Lang { code: "en", name: "英语", native: "English" },
    Lang { code: "ja", name: "日语", native: "日本語" },
    Lang { code: "ko", name: "韩语", native: "한국어" },
    Lang { code: "ru", name: "俄语", native: "Русский" },
    Lang { code: "fr", name: "法语", native: "Français" },
    Lang { code: "de", name: "德语", native: "Deutsch" },
    Lang { code: "es", name: "西班牙语", native: "Español" },
];

/// 更多语种（菜单分隔线之后，滚动查看）
pub const MORE_LANGUAGES: &[Lang] = &[
    Lang { code: "pt", name: "葡萄牙语", native: "Português" },
    Lang { code: "it", name: "意大利语", native: "Italiano" },
    Lang { code: "ar", name: "阿拉伯语", native: "العربية" },
    Lang { code: "nl", name: "荷兰语", native: "Nederlands" },
    Lang { code: "pl", name: "波兰语", native: "Polski" },
    Lang { code: "tr", name: "土耳其语", native: "Türkçe" },
    Lang { code: "vi", name: "越南语", native: "Tiếng Việt" },
    Lang { code: "th", name: "泰语", native: "ไทย" },
    Lang { code: "id", name: "印尼语", native: "Bahasa Indonesia" },
    Lang { code: "ms", name: "马来语", native: "Bahasa Melayu" },
    Lang { code: "hi", name: "印地语", native: "हिन्दी" },
    Lang { code: "uk", name: "乌克兰语", native: "Українська" },
    Lang { code: "cs", name: "捷克语", native: "Čeština" },
    Lang { code: "sv", name: "瑞典语", native: "Svenska" },
    Lang { code: "da", name: "丹麦语", native: "Dansk" },
    Lang { code: "fi", name: "芬兰语", native: "Suomi" },
    Lang { code: "no", name: "挪威语", native: "Norsk" },
    Lang { code: "el", name: "希腊语", native: "Ελληνικά" },
    Lang { code: "he", name: "希伯来语", native: "עברית" },
    Lang { code: "ro", name: "罗马尼亚语", native: "Română" },
    Lang { code: "hu", name: "匈牙利语", native: "Magyar" },
    Lang { code: "bg", name: "保加利亚语", native: "Български" },
    Lang { code: "sk", name: "斯洛伐克语", native: "Slovenčina" },
    Lang { code: "hr", name: "克罗地亚语", native: "Hrvatski" },
    Lang { code: "sr", name: "塞尔维亚语", native: "Српски" },
    Lang { code: "fa", name: "波斯语", native: "فارسی" },
    Lang { code: "bn", name: "孟加拉语", native: "বাংলা" },
    Lang { code: "ta", name: "泰米尔语", native: "தமிழ்" },
    Lang { code: "ur", name: "乌尔都语", native: "اردو" },
    Lang { code: "ca", name: "加泰罗尼亚语", native: "Català" },
    Lang { code: "fil", name: "菲律宾语", native: "Filipino" },
];

pub fn lang_label(code: &str) -> &'static str {
    COMMON_LANGUAGES
        .iter()
        .chain(MORE_LANGUAGES.iter())
        .find(|l| l.code == code)
        .map(|l| l.name)
        .unwrap_or("中文")
}

/// 常见繁体专用字，用来区分简体/繁体（粗略够用）
const TRAD_ONLY: &[char] = &[
    '們', '個', '這', '說', '為', '國', '時', '會', '對', '來', '後', '學', '進', '種', '樣', '麼',
    '應', '與', '發', '現', '實', '際', '經', '過', '還', '開', '關', '無', '傳', '統', '語', '詞',
    '頁', '書', '車', '嗎', '讓', '從', '東', '馬', '鳥', '魚', '見', '貝', '買', '賣', '錢', '長',
    '門', '問', '間', '陽', '陰', '張', '劉', '楊', '黃', '週', '遊', '戲', '電', '腦', '網', '絡',
    '軟', '體', '硬', '檔', '資', '設', '計', '畫', '圖', '館', '醫', '藥', '華', '萬', '億', '數',
    '習', '練', '題', '寫', '讀', '聽', '歡', '樂', '愛', '師', '學', '時', '點', '鐘', '邊', '裡',
];

/// 拉丁字母语种的常用虚词，用来粗略判断源语言
const LATIN_STOPWORDS: &[(&str, &[&str])] = &[
    ("en", &["the", "and", "of", "to", "is", "in", "that", "it", "for", "with", "on", "are", "this", "be", "as", "by", "not", "from"]),
    ("fr", &["le", "la", "les", "des", "et", "est", "une", "un", "du", "que", "pour", "dans", "qui", "sur", "pas", "au", "aux", "ce", "sont", "avec"]),
    ("de", &["der", "die", "das", "und", "ist", "nicht", "ein", "eine", "mit", "von", "zu", "den", "dem", "sich", "auf", "für", "werden", "wird", "auch"]),
    ("es", &["el", "la", "los", "las", "de", "y", "que", "en", "un", "una", "por", "para", "con", "del", "se", "es", "al", "como", "más", "pero"]),
    ("pt", &["os", "as", "uma", "um", "que", "em", "para", "com", "não", "nao", "por", "do", "da", "dos", "das", "é", "ao", "como", "mais", "mas"]),
    ("it", &["il", "lo", "gli", "della", "che", "di", "un", "una", "per", "con", "non", "sono", "del", "dei", "nel", "alla", "come", "anche", "più"]),
    ("nl", &["de", "het", "een", "van", "en", "is", "niet", "op", "te", "dat", "met", "voor", "zijn", "aan", "er", "maar", "om", "ook"]),
    ("pl", &["nie", "się", "sie", "jest", "na", "do", "że", "ze", "w", "jak", "co", "tak", "ale", "przez", "dla", "od", "oraz", "jest"]),
    ("tr", &["ve", "bir", "bu", "için", "ile", "da", "de", "ne", "çok", "daha", "olarak", "gibi", "var", "yok", "ama", "ise", "olan"]),
    ("vi", &["và", "của", "là", "có", "không", "được", "trong", "cho", "một", "các", "những", "với", "người", "này", "để", "khi", "đã"]),
    ("id", &["yang", "dan", "di", "ini", "itu", "dengan", "untuk", "tidak", "dari", "dalam", "akan", "pada", "adalah", "ke", "oleh", "sebagai", "juga"]),
    ("ms", &["yang", "dan", "di", "ini", "itu", "dengan", "untuk", "tidak", "dari", "dalam", "akan", "pada", "adalah", "ke", "oleh", "ialah", "juga"]),
    ("cs", &["je", "se", "na", "že", "ze", "to", "v", "ve", "pro", "s", "z", "do", "jak", "ale", "jsou", "není", "neni", "by", "které"]),
    ("sv", &["och", "att", "det", "som", "en", "på", "pa", "är", "ar", "av", "för", "for", "med", "till", "den", "inte", "har", "om", "också"]),
    ("da", &["og", "at", "det", "som", "en", "på", "pa", "er", "af", "for", "med", "til", "den", "ikke", "har", "om", "de", "blev", "bliver", "noget", "hvad", "jeg"]),
    ("no", &["og", "å", "det", "som", "en", "på", "pa", "er", "av", "for", "med", "til", "den", "ikke", "har", "om", "de", "ble", "blir", "noe", "hva", "jeg"]),
    ("fi", &["ja", "on", "ei", "että", "etta", "se", "oli", "kun", "hän", "han", "mutta", "tai", "joka", "ovat", "myös", "myos", "ovat"]),
    ("hu", &["és", "es", "az", "hogy", "nem", "egy", "van", "is", "de", "mint", "még", "meg", "csak", "már", "mar", "vagy", "ez"]),
    ("ro", &["și", "si", "este", "în", "in", "de", "la", "cu", "nu", "pe", "din", "pentru", "care", "se", "ce", "mai", "un", "o", "sunt"]),
    ("ca", &["el", "la", "els", "les", "de", "i", "que", "en", "un", "una", "per", "amb", "del", "se", "és", "es", "al", "com", "més"]),
    ("hr", &["je", "i", "se", "na", "da", "u", "su", "za", "od", "do", "kako", "ali", "što", "sto", "sve", "koji", "nije", "kao"]),
    ("sk", &["je", "a", "sa", "na", "že", "ze", "to", "v", "vo", "pre", "s", "z", "do", "ako", "ale", "sú", "su", "nie", "ako"]),
    ("fil", &["ang", "ng", "sa", "na", "at", "ay", "mga", "hindi", "ito", "para", "kung", "may", "si", "ni", "mga", "kanyang"]),
];

/// 粗略判断拉丁字母文本的语种：虚词命中 + 特色变音符号加分
fn latin_language(text: &str) -> &'static str {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_alphabetic() && !ch.is_ascii() && is_non_latin(ch) {
            flush_word(&mut words, &mut cur);
            continue;
        }
        if ch.is_alphabetic() {
            for lc in ch.to_lowercase() {
                cur.push(lc);
            }
        } else {
            flush_word(&mut words, &mut cur);
        }
    }
    flush_word(&mut words, &mut cur);
    let mut score = [0i32; 23];
    if words.is_empty() {
        return "en";
    }
    // 特色字母加分（下标与 LATIN_STOPWORDS 顺序一致）
    for ch in text.chars() {
        match ch {
            'ơ' | 'ư' | 'đ' | 'Đ' | 'ạ' | 'ả' | 'ấ' | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' | 'ắ' | 'ằ' | 'ẳ'
            | 'ẵ' | 'ặ' | 'ẹ' | 'ẻ' | 'ẽ' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' | 'ỉ' | 'ị' | 'ọ' | 'ỏ'
            | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ớ' | 'ờ' | 'ở' | 'ỡ' | 'ợ' | 'ụ' | 'ủ' | 'ứ' | 'ừ'
            | 'ử' | 'ữ' | 'ự' | 'ỳ' | 'ỷ' | 'ỹ' | 'ỵ' => score[9] += 2,
            'ą' | 'ć' | 'ę' | 'ł' | 'ń' | 'ś' | 'ź' | 'ż' | 'Ł' | 'Ś' | 'Ż' => score[7] += 2,
            'ğ' | 'ı' | 'ş' | 'İ' | 'Ğ' | 'Ş' => score[8] += 2,
            'ř' | 'ě' | 'ů' | 'ď' | 'ť' | 'ň' => score[12] += 2,
            'ő' | 'ű' => score[17] += 2,
            'ă' | 'ș' | 'ț' | 'Ă' | 'Ș' | 'Ț' => score[18] += 2,
            'ß' => score[2] += 2,
            'ñ' | '¿' | '¡' => score[3] += 2,
            'ã' | 'õ' => score[4] += 2,
            'å' | 'æ' | 'ø' | 'Å' | 'Æ' | 'Ø' => {
                score[13] += 1;
                score[14] += 1;
                score[15] += 1;
            }
            'œ' | 'ç' => score[1] += 1,
            'č' | 'š' | 'ž' => {
                score[12] += 1;
                score[20] += 1;
                score[21] += 1;
            }
            _ => {}
        }
    }
    for (i, (_, list)) in LATIN_STOPWORDS.iter().enumerate() {
        for w in &words {
            if list.contains(&w.as_str()) {
                score[i] += 2;
            }
        }
    }
    let mut best = 0usize;
    for i in 1..score.len() {
        if score[i] > score[best] {
            best = i;
        }
    }
    // 得分太低（词太少、没命中虚词）时保守回退到英语
    if score[best] < 4 {
        return "en";
    }
    LATIN_STOPWORDS[best].0
}

fn flush_word(words: &mut Vec<String>, cur: &mut String) {
    if !cur.is_empty() {
        words.push(std::mem::take(cur));
    }
}

fn is_non_latin(ch: char) -> bool {
    let c = ch as u32;
    (0x0370..=0x03ff).contains(&c)
        || (0x0400..=0x052f).contains(&c)
        || (0x0590..=0x05ff).contains(&c)
        || (0x0600..=0x06ff).contains(&c)
        || (0x0750..=0x077f).contains(&c)
        || (0x0900..=0x097f).contains(&c)
        || (0x0980..=0x09ff).contains(&c)
        || (0x0b80..=0x0bff).contains(&c)
        || (0x0e00..=0x0e7f).contains(&c)
        || (0x1f00..=0x1fff).contains(&c)
        || (0x3040..=0x30ff).contains(&c)
        || (0x3400..=0x4dbf).contains(&c)
        || (0x4e00..=0x9fff).contains(&c)
        || (0xac00..=0xd7af).contains(&c)
        || (0xfb50..=0xfdff).contains(&c)
        || (0xfe70..=0xfeff).contains(&c)
}

/// 粗略判断 OCR 文本的主要语言，用来选择默认译文语言和接口的 source 参数。
pub fn detect_language(text: &str) -> &'static str {
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut cjk = 0usize;
    let mut latin = 0usize;
    let mut cyrillic = 0usize;
    let mut arabic = 0usize;
    let mut hebrew = 0usize;
    let mut greek = 0usize;
    let mut thai = 0usize;
    let mut deva = 0usize;
    let mut bengali = 0usize;
    let mut tamil = 0usize;
    let mut other = 0usize;
    let mut trad = 0usize;
    let mut uk_hint = 0usize;
    let mut sr_hint = 0usize;
    let mut fa_hint = 0usize;
    let mut ur_hint = 0usize;
    for ch in text.chars() {
        let c = ch as u32;
        if (0x3040..=0x30ff).contains(&c) || (0x31f0..=0x31ff).contains(&c) || (0xff66..=0xff9d).contains(&c) {
            kana += 1;
        } else if (0xac00..=0xd7af).contains(&c) || (0x1100..=0x11ff).contains(&c) {
            hangul += 1;
        } else if (0x4e00..=0x9fff).contains(&c) || (0x3400..=0x4dbf).contains(&c) {
            cjk += 1;
            if TRAD_ONLY.contains(&ch) {
                trad += 1;
            }
        } else if (0x0400..=0x052f).contains(&c) {
            cyrillic += 1;
            match ch {
                'і' | 'ї' | 'є' | 'ґ' | 'І' | 'Ї' | 'Є' | 'Ґ' => uk_hint += 1,
                'ђ' | 'ћ' | 'џ' | 'љ' | 'њ' | 'Ђ' | 'Ћ' | 'Џ' | 'Љ' | 'Њ' | 'ј' | 'Ј' => sr_hint += 1,
                _ => {}
            }
        } else if (0x0600..=0x06ff).contains(&c) || (0x0750..=0x077f).contains(&c) || (0xfb50..=0xfdff).contains(&c) || (0xfe70..=0xfeff).contains(&c) {
            arabic += 1;
            match ch {
                'پ' | 'چ' | 'ژ' | 'گ' | 'ک' | 'ی' => fa_hint += 1,
                'ٹ' | 'ڈ' | 'ڑ' | 'ں' | 'ے' | 'ھ' => ur_hint += 1,
                _ => {}
            }
        } else if (0x0590..=0x05ff).contains(&c) {
            hebrew += 1;
        } else if (0x0370..=0x03ff).contains(&c) || (0x1f00..=0x1fff).contains(&c) {
            greek += 1;
        } else if (0x0e00..=0x0e7f).contains(&c) {
            thai += 1;
        } else if (0x0900..=0x097f).contains(&c) {
            // U+0964/U+0965（句号「।」「॥」）在孟加拉语等文字里也通用，不计入天城文
            if ch != '\u{0964}' && ch != '\u{0965}' {
                deva += 1;
            }
        } else if (0x0980..=0x09ff).contains(&c) {
            bengali += 1;
        } else if (0x0b80..=0x0bff).contains(&c) {
            tamil += 1;
        } else if ch.is_ascii_alphabetic() || ((0x00c0..=0x024f).contains(&c) && ch.is_alphabetic()) {
            latin += 1;
        } else if ch.is_alphabetic() {
            other += 1;
        }
    }
    let letters = kana + hangul + cjk + latin + cyrillic + arabic + hebrew + greek + thai + deva + bengali + tamil + other;
    if letters == 0 {
        return "en";
    }
    if kana >= 2 || (kana > 0 && kana * 3 >= cjk) {
        "ja"
    } else if hangul > 0 && hangul >= cjk && hangul * 2 >= latin {
        "ko"
    } else if cjk > 0 && cjk * 2 >= latin && cjk * 2 >= cyrillic && cjk * 2 >= arabic && cjk >= other {
        // 粗略区分简繁：繁体专用字占汉字一定比例即判为繁体
        if trad >= 2 && trad * 12 >= cjk {
            "zh-TW"
        } else {
            "zh-CN"
        }
    } else if cyrillic > 0 && cyrillic >= latin && cyrillic >= cjk {
        // і/ї/є/ґ 基本只出现在乌克兰语；ђ/ћ/џ/љ/њ 基本只出现在塞尔维亚语
        if uk_hint >= 1 && sr_hint == 0 {
            "uk"
        } else if sr_hint >= 1 {
            "sr"
        } else {
            "ru"
        }
    } else if arabic > 0 && arabic >= latin && arabic >= cjk {
        // ٹ/ڈ/ڑ/ں/ے/ھ 基本只出现在乌尔都语；پ/چ/ژ/گ 基本只出现在波斯语（乌尔都语也用 ی/ک，所以先判乌尔都语）
        if ur_hint >= 1 {
            "ur"
        } else if fa_hint >= 1 {
            "fa"
        } else {
            "ar"
        }
    } else if hebrew > 0 && hebrew * 2 >= letters {
        "he"
    } else if greek > 0 && greek * 2 >= letters {
        "el"
    } else if thai > 0 && thai * 2 >= letters {
        "th"
    } else if deva > 0 && deva * 2 >= letters {
        "hi"
    } else if bengali > 0 && bengali * 2 >= letters {
        "bn"
    } else if tamil > 0 && tamil * 2 >= letters {
        "ta"
    } else if latin > 0 {
        latin_language(text)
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