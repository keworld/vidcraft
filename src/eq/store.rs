//! Save/load EQ presets and session state as JSON (spec §7).
//! No `serde_json` dependency: the schema is fixed and small.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::eq::model::{clamp_gain, clamp_preamp, Band, EqState, MAX_BANDS, MIN_BANDS};
use crate::settings;

pub const FORMAT: &str = "video-player-eq";
pub const VERSION: u32 = 1;
pub const MAX_FILE_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct EqFile {
    pub format: String,
    pub version: u32,
    pub name: String,
    pub enabled: Option<bool>,
    pub auto_preamp: bool,
    pub preamp_db: f32,
    pub bands: Vec<Band>,
}

impl EqFile {
    pub fn from_state(name: &str, state: &EqState) -> Self {
        Self {
            format: FORMAT.to_string(),
            version: VERSION,
            name: name.to_string(),
            enabled: Some(state.enabled),
            auto_preamp: state.auto_preamp,
            preamp_db: clamp_preamp(state.preamp_db),
            bands: state.bands.clone(),
        }
    }

    pub fn to_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");
        out.push_str(&format!("  \"format\": {},\n", json_string(&self.format)));
        out.push_str(&format!("  \"version\": {},\n", self.version));
        out.push_str(&format!("  \"name\": {},\n", json_string(&self.name)));
        if let Some(enabled) = self.enabled {
            out.push_str(&format!("  \"enabled\": {},\n", if enabled { "true" } else { "false" }));
        }
        out.push_str(&format!(
            "  \"auto_preamp\": {},\n",
            if self.auto_preamp { "true" } else { "false" }
        ));
        out.push_str(&format!("  \"preamp_db\": {},\n", format_number(self.preamp_db)));
        out.push_str("  \"bands\": [\n");
        for (i, band) in self.bands.iter().enumerate() {
            let comma = if i + 1 == self.bands.len() { "" } else { "," };
            out.push_str(&format!(
                "    {{ \"freq_hz\": {}, \"gain_db\": {} }}{}\n",
                format_number(band.freq_hz),
                format_number(band.gain_db),
                comma
            ));
        }
        out.push_str("  ]\n}\n");
        out
    }
}

pub fn save(path: &Path, file: &EqFile) -> Result<(), String> {
    let json = file.to_json();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Không tạo được thư mục {}: {e}", parent.display()))?;
    }
    let tmp = tmp_path(path);
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("Không ghi được {}: {e}", tmp.display()))?;
        f.write_all(json.as_bytes())
            .map_err(|e| format!("Không ghi được {}: {e}", tmp.display()))?;
        f.sync_all().ok();
    }
    fs::rename(&tmp, path).map_err(|e| format!("Không lưu được {}: {e}", path.display()))
}

pub fn load(path: &Path) -> Result<EqFile, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Không đọc được {}: {e}", path.display()))?;
    if meta.len() > MAX_FILE_BYTES {
        return Err("File quá lớn".to_string());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("Không đọc được {}: {e}", path.display()))?;
    parse(&text)
}

pub fn parse(text: &str) -> Result<EqFile, String> {
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err("File quá lớn".to_string());
    }
    let value = JsonParser::new(text).parse_value().map_err(|e| format!("JSON không hợp lệ: {e}"))?;
    let obj = value.as_object().ok_or_else(|| "File EQ phải là JSON object".to_string())?;

    let format = obj_get(obj, "format").and_then(JsonValue::as_str).unwrap_or("");
    let version = obj_get(obj, "version").and_then(JsonValue::as_u32).unwrap_or(u32::MAX);
    if format != FORMAT || version != VERSION {
        return Err("Không đúng định dạng hoặc version".to_string());
    }
    let name = obj_get(obj, "name").and_then(JsonValue::as_str).unwrap_or("Preset").to_string();
    let enabled = obj_get(obj, "enabled").and_then(JsonValue::as_bool);
    let auto_preamp = obj_get(obj, "auto_preamp").and_then(JsonValue::as_bool).unwrap_or(false);
    let preamp_db = obj_get(obj, "preamp_db").and_then(JsonValue::as_f32).ok_or_else(|| "preamp_db không hợp lệ".to_string())?;
    let bands_value = obj_get(obj, "bands").and_then(JsonValue::as_array).ok_or_else(|| "bands không hợp lệ".to_string())?;
    if !(MIN_BANDS..=MAX_BANDS).contains(&bands_value.len()) {
        return Err("Số band phải nằm trong 3–31".to_string());
    }
    let mut bands = Vec::with_capacity(bands_value.len());
    for item in bands_value {
        let band = item.as_object().ok_or_else(|| "Band không hợp lệ".to_string())?;
        let freq_hz = obj_get(band, "freq_hz").and_then(JsonValue::as_f32).ok_or_else(|| "freq_hz không hợp lệ".to_string())?;
        let gain_db = obj_get(band, "gain_db").and_then(JsonValue::as_f32).ok_or_else(|| "gain_db không hợp lệ".to_string())?;
        if !freq_hz.is_finite() || !(20.0..=20_000.0).contains(&freq_hz) || !gain_db.is_finite() {
            return Err("Giá trị band không hợp lệ".to_string());
        }
        bands.push(Band { freq_hz, gain_db: clamp_gain(gain_db) });
    }
    if bands.windows(2).any(|w| w[1].freq_hz < w[0].freq_hz * 1.1) {
        return Err("Tần số band phải tăng dần (>=1.1x)".to_string());
    }

    Ok(EqFile {
        format: FORMAT.to_string(),
        version: VERSION,
        name,
        enabled,
        auto_preamp,
        preamp_db: clamp_preamp(preamp_db),
        bands,
    })
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("eq")
        .to_string();
    name.push_str(".tmp");
    path.with_file_name(name)
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn format_number(value: f32) -> String {
    if (value - value.round()).abs() < 0.0001 {
        format!("{:.1}", value)
    } else {
        let s = format!("{value:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

// ---- tiny JSON parser (enough for the fixed EQ schema) ----

#[derive(Clone, Debug, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    fn as_object(&self) -> Option<&[(String, JsonValue)]> {
        match self { Self::Object(v) => Some(v), _ => None }
    }
    fn as_array(&self) -> Option<&[JsonValue]> {
        match self { Self::Array(v) => Some(v), _ => None }
    }
    fn as_str(&self) -> Option<&str> {
        match self { Self::String(v) => Some(v), _ => None }
    }
    fn as_bool(&self) -> Option<bool> {
        match self { Self::Bool(v) => Some(*v), _ => None }
    }
    fn as_f32(&self) -> Option<f32> {
        match self {
            Self::Number(v) if v.is_finite() => Some(*v as f32),
            _ => None,
        }
    }
    fn as_u32(&self) -> Option<u32> {
        match self {
            Self::Number(v) if v.is_finite() && *v >= 0.0 && *v <= u32::MAX as f64 => Some(*v as u32),
            _ => None,
        }
    }
}

fn obj_get<'a>(obj: &'a [(String, JsonValue)], key: &str) -> Option<&'a JsonValue> {
    obj.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self { bytes: text.as_bytes(), pos: 0 }
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(JsonValue::String),
            Some(b't') => self.consume_literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.consume_literal(b"false", JsonValue::Bool(false)),
            Some(b'n') => self.consume_literal(b"null", JsonValue::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            Some(c) => Err(format!("ký tự không mong đợi '{}'", c as char)),
            None => Err("JSON rỗng".to_string()),
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, String> {
        self.expect(b'{')?;
        self.skip_ws();
        let mut items = Vec::new();
        if self.try_consume(b'}') {
            return Ok(JsonValue::Object(items));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect(b':')?;
            let value = self.parse_value()?;
            items.push((key, value));
            self.skip_ws();
            if self.try_consume(b'}') {
                break;
            }
            self.expect(b',')?;
        }
        Ok(JsonValue::Object(items))
    }

    fn parse_array(&mut self) -> Result<JsonValue, String> {
        self.expect(b'[')?;
        self.skip_ws();
        let mut items = Vec::new();
        if self.try_consume(b']') {
            return Ok(JsonValue::Array(items));
        }
        loop {
            let value = self.parse_value()?;
            items.push(value);
            self.skip_ws();
            if self.try_consume(b']') {
                break;
            }
            self.expect(b',')?;
        }
        Ok(JsonValue::Array(items))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = String::new();
        while let Some(ch) = self.next() {
            match ch {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.next().ok_or_else(|| "escape không hợp lệ".to_string())?;
                    let decoded = match esc {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{0008}',
                        b'f' => '\u{000C}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let code = self.parse_hex4()?;
                            char::from_u32(code).ok_or_else(|| "unicode escape không hợp lệ".to_string())?
                        }
                        _ => return Err("escape không hợp lệ".to_string()),
                    };
                    out.push(decoded);
                }
                c if c < 0x20 => return Err("chuỗi JSON không hợp lệ".to_string()),
                c => out.push(c as char),
            }
        }
        Err("chuỗi JSON chưa đóng".to_string())
    }

    fn parse_hex4(&mut self) -> Result<u32, String> {
        let mut value: u32 = 0;
        for _ in 0..4 {
            let ch = self.next().ok_or_else(|| "unicode escape không hợp lệ".to_string())?;
            let digit = match ch {
                b'0'..=b'9' => (ch - b'0') as u32,
                b'a'..=b'f' => (ch - b'a' + 10) as u32,
                b'A'..=b'F' => (ch - b'A' + 10) as u32,
                _ => return Err("unicode escape không hợp lệ".to_string()),
            };
            value = (value << 4) | digit;
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| "số không hợp lệ".to_string())?;
        let number: f64 = text.parse().map_err(|_| "số không hợp lệ".to_string())?;
        if !number.is_finite() {
            return Err("số không hợp lệ".to_string());
        }
        Ok(JsonValue::Number(number))
    }

    fn consume_literal(&mut self, literal: &[u8], value: JsonValue) -> Result<JsonValue, String> {
        if self.bytes.get(self.pos..self.pos + literal.len()) == Some(literal) {
            self.pos += literal.len();
            Ok(value)
        } else {
            Err("token không hợp lệ".to_string())
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.pos += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }
    fn next(&mut self) -> Option<u8> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }
    fn expect(&mut self, expected: u8) -> Result<(), String> {
        match self.next() {
            Some(ch) if ch == expected => Ok(()),
            Some(ch) => Err(format!("mong đợi '{}', gặp '{}'", expected as char, ch as char)),
            None => Err("JSON kết thúc sớm".to_string()),
        }
    }
    fn try_consume(&mut self, expected: u8) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
}

/// Path to the persisted EQ session state (`state.json`) next to config.
pub fn state_path() -> PathBuf {
    settings::config_path()
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("eq-state.json")
}

/// Load session state; on corruption, back it up and return Flat.
pub fn load_state() -> EqFile {
    let path = state_path();
    match load(&path) {
        Ok(file) => file,
        Err(_) if path.exists() => {
            let bak = path.with_extension("json.bak");
            let _ = fs::rename(&path, &bak);
            EqFile::from_state("Flat", &EqState::flat(10))
        }
        Err(_) => EqFile::from_state("Flat", &EqState::flat(10)),
    }
}

/// Save session state atomically.
pub fn save_state(file: &EqFile) -> Result<(), String> {
    save(&state_path(), file)
}

#[cfg(test)]
#[path = "../tests/eq/store.rs"]
mod tests;
