use super::{PluginSpec, ReadError, config};
use island_core::{activity::HOST_ALERT_CHANNEL, arbiter::PluginPolicy};
use std::{collections::BTreeMap, path::PathBuf, str::Lines, sync::Arc};

pub(super) fn parse(
    source: PathBuf,
    script: Arc<str>,
    directory_plugin: bool,
) -> Result<PluginSpec, ReadError> {
    let mut lines = first_block(&script)?.lines();
    if lines.by_ref().map(str::trim).find(|l| !l.is_empty()) != Some("==IslandPlugin==") {
        return Err(ReadError::Invalid("missing ==IslandPlugin== Header".into()));
    }
    let fields = metadata(&mut lines)?;
    let field = |key: &str| fields.get(key).copied().filter(|value| !value.is_empty());
    let required =
        |key: &str| field(key).ok_or_else(|| ReadError::Invalid(format!("missing or empty {key}")));
    let id = required("@id")?;
    if id == HOST_ALERT_CHANNEL
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(ReadError::Invalid(format!("invalid plugin id {id:?}")));
    }
    let api = required("@api")?;
    if api.parse::<u32>() != Ok(1) {
        return Err(ReadError::Invalid(format!(
            "unsupported @api {api:?}, expected 1"
        )));
    }
    let name = required("@name")?.to_owned();
    let version = required("@version")?.to_owned();
    let mut settings = None;
    let mut channels = None;
    while let Some(line) = lines.next() {
        match line.trim() {
            "" => {}
            "==Settings==" if settings.is_none() => {
                settings = Some(toml_section(&mut lines, "==/Settings==")?)
            }
            "==Channels==" if channels.is_none() => {
                channels = Some(toml_section(&mut lines, "==/Channels==")?)
            }
            other => {
                return Err(ReadError::Invalid(format!(
                    "unexpected Header line {other:?}"
                )));
            }
        }
    }
    Ok(PluginSpec {
        id: id.to_owned(),
        policy: PluginPolicy {
            name: Some(name.as_str().into()),
            channels: config::channels(channels.unwrap_or_default())?,
            ..PluginPolicy::default()
        },
        name,
        version,
        api: 1,
        author: field("@author").map(str::to_owned),
        description: field("@description").map(str::to_owned),
        source,
        directory_plugin,
        script,
        settings: settings.unwrap_or_default(),
    })
}

/// After a BOM or shebang, only Lua whitespace and line comments may precede the first long comment.
/// Match its exact bracket level, even when a TOML string contains a shorter delimiter.
fn first_block(source: &str) -> Result<&str, ReadError> {
    let after_line = |s: &str| s.find(['\n', '\r']).unwrap_or(s.len());
    let mut rest = source.strip_prefix('\u{feff}').unwrap_or(source);
    if rest.starts_with("#!") {
        rest = &rest[after_line(rest)..];
    }
    loop {
        let comment = rest
            .trim_ascii_start()
            .strip_prefix("--")
            .ok_or_else(|| ReadError::Invalid("expected a leading Header comment".into()))?;
        if let Some(bracket) = comment.strip_prefix('[') {
            let tail = bracket.trim_start_matches('=');
            if let Some(body) = tail.strip_prefix('[') {
                let equals = &bracket[..bracket.len() - tail.len()];
                let close = format!("]{equals}]");
                return body
                    .split_once(&close)
                    .map(|(text, _)| text)
                    .ok_or_else(|| ReadError::Invalid("unterminated Header comment".into()));
            }
        }
        rest = &comment[after_line(comment)..];
    }
}

fn metadata<'a>(lines: &mut Lines<'a>) -> Result<BTreeMap<&'a str, &'a str>, ReadError> {
    let mut fields = BTreeMap::new();
    for line in lines {
        let line = line.trim();
        // A separating space distinguishes a trailing comment from a value such as "a--b".
        let line = line
            .match_indices("--")
            .find(|(i, _)| *i == 0 || line[..*i].ends_with(char::is_whitespace))
            .map_or(line, |(i, _)| line[..i].trim_end());
        if line == "==/IslandPlugin==" {
            return Ok(fields);
        }
        if line.is_empty() {
            continue;
        }
        let (key, value) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        if !key.starts_with('@') || key.len() == 1 || fields.insert(key, value.trim()).is_some() {
            return Err(ReadError::Invalid(format!(
                "invalid or duplicate Header field {key:?}"
            )));
        }
    }
    Err(ReadError::Invalid("missing ==/IslandPlugin==".into()))
}

fn toml_section(lines: &mut Lines<'_>, end: &str) -> Result<toml::Table, ReadError> {
    let mut document = String::new();
    let mut first_error = None;
    for line in lines {
        if line.trim() == end {
            // A line inside a multiline TOML string can also spell the end marker.
            match document.parse() {
                Ok(table) => return Ok(table),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        document.push_str(line);
        document.push('\n');
    }
    Err(first_error.map_or_else(
        || ReadError::Invalid(format!("missing {end}")),
        ReadError::Toml,
    ))
}
