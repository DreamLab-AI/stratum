//! What a check finds, and the choice between the two forms of file.

use serde_json::Value;

use crate::{compact, full};

/// The icon ids of the Isoflow collection of `@isoflow/isopacks` 0.0.10:
/// the names of its 37 SVG files without the extension, in the order of
/// the bytes. `NOTICE` gives the collection's licence.
pub const GENERIC_ICONS: [&str; 37] = [
    "block",
    "cache",
    "cardterminal",
    "cloud",
    "cronjob",
    "cube",
    "desktop",
    "diamond",
    "dns",
    "document",
    "firewall",
    "function-module",
    "image",
    "laptop",
    "loadbalancer",
    "lock",
    "mail",
    "mailmultiple",
    "mobiledevice",
    "office",
    "package-module",
    "paymentcard",
    "plane",
    "printer",
    "pyramid",
    "queue",
    "router",
    "server",
    "speech",
    "sphere",
    "storage",
    "switch-module",
    "tower",
    "truck",
    "truck-2",
    "user",
    "vm",
];

/// How the ids of the four other collections of that package begin. Of
/// their 1,025 ids, 1,020 are one of these prefixes, a hyphen and a name;
/// four are a bare prefix between underscores and one has no hyphen. No id
/// of those collections is carried here.
pub const VENDOR_PREFIXES: [&str; 4] = ["aws", "azure", "gcp", "k8s"];

/// Which of the two forms a file is in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Form {
    Full,
    Compact,
}

impl Form {
    pub fn name(self) -> &'static str {
        match self {
            Form::Full => "full",
            Form::Compact => "compact",
        }
    }
}

/// One finding. `path` is the place in the file, its steps joined by dots
/// and empty for the whole file; `code` is stable and `message` is for a
/// reader. A message never quotes a string of the file except an id, and
/// the report escapes those.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Issue {
    pub code: &'static str,
    pub path: String,
    pub message: String,
}

/// Findings gathered while one file is walked.
#[derive(Default)]
pub struct Findings {
    pub errors: Vec<Issue>,
    pub warnings: Vec<Issue>,
    /// Set by an error after which the reference checks are not run: a
    /// value of the wrong type, a missing value, or a word outside a fixed
    /// list. A value that is only too long or out of range does not set it.
    pub aborted: bool,
}

impl Findings {
    /// An error that stops the reference checks.
    pub fn fatal(&mut self, code: &'static str, path: &Path, message: String) {
        self.aborted = true;
        self.error(code, path, message);
    }

    /// An error that does not.
    pub fn error(&mut self, code: &'static str, path: &Path, message: String) {
        self.errors.push(Issue {
            code,
            path: path.to_string(),
            message,
        });
    }

    pub fn warn(&mut self, code: &'static str, path: &Path, message: String) {
        self.warnings.push(Issue {
            code,
            path: path.to_string(),
            message,
        });
    }
}

/// A place in the file.
#[derive(Clone, Default)]
pub struct Path(Vec<String>);

impl Path {
    pub fn key(&self, key: &str) -> Path {
        let mut steps = self.0.clone();
        steps.push(key.to_owned());
        Path(steps)
    }

    pub fn index(&self, index: usize) -> Path {
        self.key(&index.to_string())
    }
}

impl std::fmt::Display for Path {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join("."))
    }
}

/// Counts for the line that says a file was accepted.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Counts {
    pub items: usize,
    pub views: usize,
    pub connectors: usize,
}

/// The report on one file.
#[derive(Debug)]
pub struct FileReport {
    pub file: String,
    /// `None` when the bytes are not JSON.
    pub form: Option<Form>,
    pub counts: Counts,
    pub errors: Vec<Issue>,
    pub warnings: Vec<Issue>,
}

impl FileReport {
    pub fn accepted(&self) -> bool {
        self.errors.is_empty()
    }
}

/// The name of a JSON value's type, for messages.
pub fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// The length the editor's schema measures: UTF-16 code units, which is
/// what a JavaScript string's `length` is.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Check the bytes of one file.
pub fn check_bytes(file: &str, bytes: &[u8]) -> FileReport {
    let mut findings = Findings::default();
    let root: Value = match serde_json::from_slice(bytes) {
        Ok(root) => root,
        Err(e) => {
            // The parser's category and position, and none of the text.
            let what = match e.classify() {
                serde_json::error::Category::Io => "could not be read",
                serde_json::error::Category::Syntax => "is not JSON",
                serde_json::error::Category::Data => "holds a value JSON does not allow here",
                serde_json::error::Category::Eof => "ends before the JSON does",
            };
            findings.fatal(
                "not_json",
                &Path::default(),
                format!("the file {what} (line {}, column {})", e.line(), e.column()),
            );
            return FileReport {
                file: file.to_owned(),
                form: None,
                counts: Counts::default(),
                errors: findings.errors,
                warnings: findings.warnings,
            };
        }
    };

    // The editor's own test: `rawData._?.f === 'compact'`.
    let is_compact = root
        .get("_")
        .and_then(|meta| meta.get("f"))
        .and_then(Value::as_str)
        == Some("compact");
    let (form, counts) = if is_compact {
        (Form::Compact, compact::check(&root, &mut findings))
    } else {
        (Form::Full, full::check(&root, &mut findings))
    };
    FileReport {
        file: file.to_owned(),
        form: Some(form),
        counts,
        errors: findings.errors,
        warnings: findings.warnings,
    }
}
