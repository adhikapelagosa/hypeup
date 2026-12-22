//! Root-cause codes for incidents and their human-readable labels.
//!
//! Codes are stored in `incidents.cause`: 'T/O', 'DNS', 'REF', 'SSL', 'CON',
//! 'RDR', or an HTTP status code such as '500'.

/// Short tag shown in the coloured badge, e.g. "T/O" or "503".
pub fn tag(code: &str) -> String {
    if code.is_empty() {
        "ERR".into()
    } else {
        code.to_string()
    }
}

/// Human-readable label, e.g. "Connection Timeout" or "Service Unavailable".
pub fn label(code: &str) -> String {
    match code {
        "T/O" => "Connection Timeout".into(),
        "DNS" => "DNS Resolving Problem".into(),
        "REF" => "Connection Refused".into(),
        "SSL" => "SSL / Certificate Error".into(),
        "CON" => "Connection Failed".into(),
        "RDR" => "Too Many Redirects".into(),
        _ => match code
            .parse::<u16>()
            .ok()
            .and_then(|c| reqwest::StatusCode::from_u16(c).ok())
        {
            Some(status) => status
                .canonical_reason()
                .map(str::to_string)
                .unwrap_or_else(|| format!("HTTP {code}")),
            None => "Unknown Error".into(),
        },
    }
}
