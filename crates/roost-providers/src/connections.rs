use std::{
    process::Command,
    time::{Duration, Instant},
};

use roost_core::{
    Project,
    discovery::{ConnectionSnapshot, QueueConnection, ResolvedPhp},
    unix_timestamp,
};
use serde::Deserialize;

use crate::{Error, Resolver, safe_identifier};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeOutput {
    default: Option<String>,
    connections: Vec<QueueConnection>,
    omitted_connections: u32,
    #[serde(default)]
    default_queue: Option<String>,
    #[serde(default)]
    php_version: Option<String>,
    #[serde(default)]
    laravel_version: Option<String>,
}

pub struct CandidateConnections {
    pub connections: ConnectionSnapshot,
    pub default_queue: Option<String>,
    pub php_version: Option<String>,
    pub laravel_version: Option<String>,
}

pub fn discover_connections(
    resolver: &Resolver,
    project: &Project,
    php: &ResolvedPhp,
) -> Result<ConnectionSnapshot, Error> {
    let command = probe_command(resolver, project, php, None)?;
    let execution = roost_process::run_probe(
        command,
        &resolver.environment(),
        Duration::from_millis(2400),
        64 * 1024,
    )
    .map_err(Error::DiscoveryProbe)?;
    Ok(parse_snapshot(&execution, php)?.connections)
}

pub fn discover_candidate_connections(
    resolver: &Resolver,
    project: &Project,
    php: &ResolvedPhp,
    directory: &roost_process::ProbeDirectory,
    deadline: Instant,
) -> Result<CandidateConnections, Error> {
    let command = probe_command(resolver, project, php, Some(directory))?;
    let cleanup = Duration::from_millis(250);
    let execution = roost_process::run_probe_before(
        command,
        &resolver.environment(),
        deadline - cleanup,
        deadline,
        64 * 1024,
    )
    .map_err(Error::DiscoveryProbe)?;
    parse_snapshot(&execution, php)
}

fn probe_command(
    resolver: &Resolver,
    project: &Project,
    php: &ResolvedPhp,
    directory: Option<&roost_process::ProbeDirectory>,
) -> Result<Command, Error> {
    project.validate_location().map_err(|_| Error::Project)?;
    if !project.path.join("vendor/autoload.php").is_file()
        || !project.path.join("bootstrap/app.php").is_file()
    {
        return Err(Error::BootstrapFiles);
    }
    let mut command = match directory {
        Some(directory) => resolver.pinned_command(&php.path, directory)?,
        None => resolver.command(&php.path, &project.path),
    };
    let script = include_str!("connections.php")
        .strip_prefix("<?php\n")
        .expect("embedded probe starts with a PHP opening tag");
    command.args([
        "-d",
        "memory_limit=128M",
        "-d",
        "max_execution_time=2",
        "-r",
    ]);
    if directory.is_some() {
        command.arg(format!("$roostSetup = true;\n{script}"));
    } else {
        command.arg(script);
    }
    Ok(command)
}

fn parse_snapshot(output: &[u8], php: &ResolvedPhp) -> Result<CandidateConnections, Error> {
    let ProbeOutput {
        default,
        mut connections,
        omitted_connections,
        default_queue,
        php_version,
        laravel_version,
    } = serde_json::from_slice(output).map_err(|_| Error::InvalidOutput)?;
    if connections.len() > 128
        || connections.iter().any(|entry| {
            !safe_identifier(&entry.name)
                || entry
                    .driver
                    .as_ref()
                    .is_some_and(|name| !safe_identifier(name))
        })
    {
        return Err(Error::InvalidOutput);
    }
    connections.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    if connections
        .windows(2)
        .any(|pair| pair[0].name == pair[1].name)
    {
        return Err(Error::InvalidOutput);
    }
    let default = default.filter(|name| {
        connections
            .iter()
            .any(|connection| &connection.name == name)
    });
    let default_queue = default_queue.filter(|name| default.is_some() && safe_identifier(name));
    let version =
        |value: Option<String>| value.filter(|version| crate::php_info::version(version).is_some());
    Ok(CandidateConnections {
        connections: ConnectionSnapshot {
            default,
            connections,
            omitted_connections,
            observed_at: unix_timestamp(),
            php_source: php.source,
        },
        default_queue,
        php_version: version(php_version),
        laravel_version: version(laravel_version),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use roost_core::discovery::PhpSource;

    #[test]
    fn accepts_only_symbolic_connection_names_and_documented_fields() {
        let php = ResolvedPhp {
            path: "/php".into(),
            source: PhpSource::Override,
        };
        let data = br#"{"default":"db","connections":[{"name":"redis","driver":"redis"},{"name":"db","driver":"database"}],"omitted_connections":0}"#;
        let parsed = parse_snapshot(data, &php).unwrap().connections;
        assert_eq!(parsed.default.as_deref(), Some("db"));
        assert_eq!(parsed.connections[0].name, "db");
        for data in [
            br#"{"default":"db","connections":[{"name":"db","driver":"database","password":"private"}],"omitted_connections":0}"#.as_slice(),
            br#"{"default":null,"connections":[{"name":"redis://user:password@host","driver":"redis"}],"omitted_connections":0}"#,
            br#"{"default":null,"connections":[{"name":"ghp_secretvalue","driver":"redis"}],"omitted_connections":0}"#,
        ] {
            assert!(matches!(parse_snapshot(data, &php), Err(Error::InvalidOutput)));
        }
    }
}
