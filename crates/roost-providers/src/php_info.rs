use std::path::Path;

pub(super) fn version(value: &str) -> Option<&str> {
    let mut parts = value.splitn(3, '.');
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    (value.len() <= 48
        && parts.next().is_some_and(digits)
        && parts.next().is_some_and(digits)
        && parts
            .next()
            .is_some_and(|part| part.starts_with(|c: char| c.is_ascii_digit()))
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".+-_~".contains(&byte)))
    .then_some(value)
}

// The raw output includes environment and request variables and extension
// configuration. Copy only recognized fields and validate each value.
pub(super) fn extract(output: &str) -> Option<(&str, String)> {
    let mut lines = output.lines();
    if lines.next() != Some("phpinfo()") {
        return None;
    }
    let version = version(lines.next()?.strip_prefix("PHP Version => ")?)?;
    let mut rows = vec![format!("PHP Version => {version}")];
    let mut seen = std::collections::HashSet::new();
    for line in lines.take_while(|line| !matches!(*line, "Environment" | "PHP Variables")) {
        let Some((key, values)) = line.split_once(" => ") else {
            continue;
        };
        let value = values.split(" => ").next().unwrap_or_default();
        if valid(key, value) && seen.insert(key) {
            rows.push(format!("{key} => {value}"));
        }
    }
    Some((version, rows.join("\n")))
}

fn valid(key: &str, value: &str) -> bool {
    match key {
        "Server API" => value == "Command Line Interface",
        "Thread Safety" | "Zend Memory Manager" => matches!(value, "enabled" | "disabled"),
        "Loaded Configuration File" => {
            value == "(none)"
                || (value.len() <= 256
                    && Path::new(value).is_absolute()
                    && !value
                        .chars()
                        .any(|ch| ch.is_control() || matches!(ch, '=' | '?' | '@'))
                    && !value.contains("://"))
        }
        "memory_limit"
        | "max_execution_time"
        | "max_input_time"
        | "upload_max_filesize"
        | "post_max_size" => value
            .strip_suffix(['K', 'M', 'G', 'k', 'm', 'g'])
            .unwrap_or(value)
            .parse::<i64>()
            .is_ok(),
        "display_errors" => matches!(value, "On" | "Off" | "STDOUT" | "STDERR"),
        "log_errors" | "opcache.enable_cli" => matches!(value, "On" | "Off"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_projects_safe_fields_and_ignores_other_values_and_environment() {
        let output = "phpinfo()\nPHP Version => 8.4.14\nServer API => Command Line Interface\n\
            Loaded Configuration File => /path to/php.ini\n\
            memory_limit => 128M => 128M\nmax_input_time => secret\n\
            extension.password => secret\nEnvironment\n\
            DATABASE_URL => secret\nupload_max_filesize => 5M\n";
        let (version, info) = extract(output).unwrap();
        assert_eq!(version, "8.4.14");
        assert_eq!(
            info,
            "PHP Version => 8.4.14\nServer API => Command Line Interface\n\
            Loaded Configuration File => /path to/php.ini\nmemory_limit => 128M"
        );
        assert!(extract("phpinfo()\nPHP Version => secret").is_none());
    }
}
