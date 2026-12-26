use abapreach::cli::{Cli, Command};
use abapreach::config::{
    Config, ConfigPaths, Connection, LocalCredentialsPermission, RfcConfig, SaprouterSource,
    classify_credentials_mode, local_credentials_permission, scrub, tls_warning,
};
use abapreach::policy::{McpRun, McpRunSnippet, WritePolicy};
use clap::Parser;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The RFC block of a connection the test expects to have one.
fn rfc(connection: &Connection) -> &RfcConfig {
    connection.rfc.as_ref().expect("RFC configured")
}

fn rfc_mut(connection: &mut Connection) -> &mut RfcConfig {
    connection.rfc.as_mut().expect("RFC configured")
}

#[test]
fn resolves_config_env_credentials_and_defaults() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let local = directory.path().join("connections.local.json");
    let config = concat!(
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"#,
        r#""client":"ignored","rfc":{"ashost":"example.com","sysnr":"00"}},{"systemId":"DV2","#,
        r#""host":"example.com","port":80,"clients":["100"],"rfc":{"ashost":"example.com","#,
        r#""sysnr":"01"},"adt":{"scheme":"http","ca_file":"ca.pem","insecure":true}}]}"#,
    );
    fs::write(&connections, config).unwrap();
    fs::write(
        &local,
        r#"{"DEV_100_USER":"local-user","DEV_100_PASS":"local-password"}"#,
    )
    .unwrap();
    let env = BTreeMap::from([
        ("DEV_100_USER".to_owned(), "environment-user".to_owned()),
        ("DEV_100_PASS".to_owned(), "environment-password".to_owned()),
        ("DV2_100_USER".to_owned(), "dv2-user".to_owned()),
        ("DV2_100_PASS".to_owned(), "dv2-password".to_owned()),
    ]);
    let connection = Config::load(ConfigPaths { connections, local }, &env)
        .unwrap()
        .resolve("dev_100", &env)
        .unwrap();

    assert_eq!(connection.id, "DEV_100");
    assert_eq!(connection.lang, "EN");
    assert_eq!(connection.user, "environment-user");
    assert_eq!(connection.password, "environment-password");
    let adt = connection.adt.clone().unwrap();

    assert_eq!(adt.host, "example.com");
    assert_eq!(adt.port, 443);
    assert_eq!(adt.scheme, "https");
    assert_eq!(adt.ca_file, None);
    assert!(!adt.insecure);
    assert_eq!(rfc(&connection).ashost, "example.com");
    assert_eq!(rfc(&connection).sysnr, "00");
    assert_eq!(rfc(&connection).saprouter, None);
    let http_connection = Config::load(
        ConfigPaths {
            connections: directory.path().join("connections.json"),
            local: directory.path().join("connections.local.json"),
        },
        &env,
    )
    .unwrap()
    .resolve("dv2_100", &env)
    .unwrap();

    let adt = http_connection.adt.unwrap();

    assert_eq!(adt.scheme, "http");
    assert_eq!(adt.ca_file, Some(PathBuf::from("ca.pem")));
    assert!(adt.insecure);
}

#[test]
fn a_server_without_an_adt_endpoint_resolves_as_rfc_only() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let config = concat!(
        r#"{"servers":[{"systemId":"QAS","clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"02"}},{"systemId":"DEV","#,
        r#""host":"example.com","port":443,"clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"00"}}]}"#,
    );
    fs::write(&connections, config).unwrap();
    let env = BTreeMap::from([
        ("QAS_100_USER".to_owned(), "qas-user".to_owned()),
        ("QAS_100_PASS".to_owned(), "qas-password".to_owned()),
        ("DEV_100_USER".to_owned(), "dev-user".to_owned()),
        ("DEV_100_PASS".to_owned(), "dev-password".to_owned()),
    ]);
    let config = Config::load(
        ConfigPaths {
            connections,
            local: directory.path().join("connections.local.json"),
        },
        &env,
    )
    .unwrap();
    let rfc_only = config.resolve("qas_100", &env).unwrap();

    assert_eq!(rfc_only.id, "QAS_100");
    assert_eq!(rfc_only.adt, None);
    assert_eq!(rfc(&rfc_only).ashost, "example.com");
    assert_eq!(rfc(&rfc_only).sysnr, "02");
    assert_eq!(tls_warning(&rfc_only), None);
    assert_eq!(
        config.resolve("dev_100", &env).unwrap().adt.unwrap().host,
        "example.com"
    );
}

#[test]
fn a_half_configured_adt_endpoint_names_the_missing_key() {
    let directory = tempfile::tempdir().unwrap();
    let env = BTreeMap::from([
        ("QAS_100_USER".to_owned(), "user".to_owned()),
        ("QAS_100_PASS".to_owned(), "password".to_owned()),
    ]);
    let resolve = |server: &str| {
        let connections = directory.path().join("connections.json");
        fs::write(
            &connections,
            format!(
                concat!(
                    r#"{{"servers":[{{"systemId":"QAS",{server},"clients":["100"],"#,
                    r#""rfc":{{"ashost":"example.com","sysnr":"00"}}}}]}}"#,
                ),
                server = server
            ),
        )
        .unwrap();
        Config::load(
            ConfigPaths {
                connections,
                local: directory.path().join("connections.local.json"),
            },
            &env,
        )
        .unwrap()
        .resolve("qas_100", &env)
        .unwrap_err()
    };

    assert_eq!(
        resolve(r#""host":"example.com""#),
        "QAS has host but no port in config"
    );
    assert_eq!(
        resolve(r#""port":443"#),
        "QAS has port but no host in config"
    );
}

#[test]
fn warning_and_scrub_cover_insecure_and_http_connections() {
    let mut connection = Connection::test_insecure();
    assert_eq!(
        tls_warning(&connection).as_deref(),
        Some("WARNING: connection DEV_100 uses insecure TLS or HTTP.")
    );
    connection.adt.as_mut().unwrap().insecure = false;
    connection.adt.as_mut().unwrap().scheme = "http".to_owned();
    assert_eq!(
        tls_warning(&connection).as_deref(),
        Some("WARNING: connection DEV_100 uses insecure TLS or HTTP.")
    );
    connection.adt.as_mut().unwrap().scheme = "https".to_owned();
    assert_eq!(tls_warning(&connection), None);
    assert_eq!(
        scrub("password=secret", &["secret".to_owned(), "".to_owned()]),
        "password=***"
    );
}

#[test]
fn local_file_is_optional_but_an_unreadable_one_stops() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let config = r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"#;
    let config =
        format!(r#"{config}"clients":["100"],"rfc":{{"ashost":"example.com","sysnr":"00"}}}}]}}"#);
    fs::write(&connections, config).unwrap();
    let env = BTreeMap::from([
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "password".to_owned()),
    ]);
    let missing = ConfigPaths {
        connections: connections.clone(),
        local: directory.path().join("absent.json"),
    };
    let connection = Config::load(missing, &env)
        .unwrap()
        .resolve("DEV_100", &env)
        .unwrap();

    assert_eq!(connection.user, "user");

    let unreadable = ConfigPaths {
        connections,
        local: directory.path().to_owned(),
    };
    assert!(
        Config::load(unreadable, &env)
            .unwrap_err()
            .starts_with("cannot read")
    );
}

#[test]
fn a_duplicate_system_id_stops_the_load_and_names_both_entries() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let paths = ConfigPaths {
        connections: connections.clone(),
        local: directory.path().join("connections.local.json"),
    };
    let env = BTreeMap::new();
    let write = |ids: &[&str]| {
        let servers: Vec<String> = ids
            .iter()
            .map(|id| {
                format!(
                    r#"{{"systemId":"{id}","host":"example.com","port":443,"clients":["100"]}}"#
                )
            })
            .collect();

        fs::write(
            &connections,
            format!(r#"{{"servers":[{}]}}"#, servers.join(",")),
        )
        .unwrap();
    };

    write(&["HD1", "QAS", "HD1"]);
    let duplicate = Config::load(paths.clone(), &env).unwrap_err();

    assert!(
        duplicate.ends_with("duplicate systemId HD1 in servers[0] and servers[2]"),
        "{duplicate}"
    );
    assert!(
        duplicate.starts_with(&connections.display().to_string()),
        "{duplicate}"
    );

    // Per entry: empty, then case, then duplicate (the index order of the loop). A lower-case id
    // answers the case error at its own index before the duplicate check sees the clash.
    write(&["dev", "DEV"]);
    let lower_first = Config::load(paths.clone(), &env).unwrap_err();

    assert!(
        lower_first.ends_with("systemId dev in servers[0] must be upper case"),
        "{lower_first}"
    );

    write(&["DEV", "dev"]);
    let lower_second = Config::load(paths.clone(), &env).unwrap_err();

    assert!(
        lower_second.ends_with("systemId dev in servers[1] must be upper case"),
        "{lower_second}"
    );

    write(&["HD1", "HD2"]);
    Config::load(paths, &env).unwrap();
}

#[test]
fn a_lower_case_system_id_stops_at_load_naming_the_file_and_the_entry() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let paths = ConfigPaths {
        connections: connections.clone(),
        local: directory.path().join("connections.local.json"),
    };
    let env = BTreeMap::new();
    let write = |ids: &[&str]| {
        let servers: Vec<String> = ids
            .iter()
            .map(|id| {
                format!(
                    r#"{{"systemId":"{id}","host":"example.com","port":443,"clients":["100"]}}"#
                )
            })
            .collect();

        fs::write(
            &connections,
            format!(r#"{{"servers":[{}]}}"#, servers.join(",")),
        )
        .unwrap();
    };

    write(&["HD1", "dev"]);
    let second = Config::load(paths.clone(), &env).unwrap_err();

    assert!(
        second.starts_with(&connections.display().to_string()),
        "{second}"
    );
    assert!(
        second.ends_with(": systemId dev in servers[1] must be upper case"),
        "{second}"
    );

    // Mixed case is lower case too, and the message shows the id as written.
    write(&["Hd1"]);
    let mixed = Config::load(paths.clone(), &env).unwrap_err();

    assert!(
        mixed.ends_with("systemId Hd1 in servers[0] must be upper case"),
        "{mixed}"
    );

    // Digits and `_` are upper case already.
    write(&["S4D"]);
    Config::load(paths, &env).unwrap();
}

#[test]
fn a_server_id_replaces_the_system_id_in_the_connection_id_and_every_key() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let local = directory.path().join("connections.local.json");
    let config = r#"{"servers":[
        {"systemId":"S4D","host":"a.example.com","port":443,"clients":["100"]},
        {"systemId":"S4D","id":"BSIM-S4D","host":"b.example.com","port":443,"clients":["100"],
         "rfc":{"ashost":"b.example.com","sysnr":"00"},
         "policies":{"mcp_write":"confirm","mcp_run":"confirm"}}]}"#;
    fs::write(&connections, config).unwrap();
    fs::write(
        &local,
        r#"{"S4D_100_USER":"a-user","S4D_100_PASS":"a-pass","BSIM-S4D_100_USER":"b-user",
            "BSIM-S4D_100_PASS":"b-pass","BSIM-S4D_SAPROUTER":"/H/router.example.com/S/3299"}"#,
    )
    .unwrap();
    let env = BTreeMap::new();
    let config = Config::load(ConfigPaths { connections, local }, &env).unwrap();
    let plain = config.resolve("s4d_100", &env).unwrap();
    let named = config.resolve("bsim-s4d_100", &env).unwrap();

    assert_eq!(
        (
            plain.id.as_str(),
            plain.system_id.as_str(),
            plain.user.as_str()
        ),
        ("S4D_100", "S4D", "a-user")
    );
    assert_eq!(plain.adt.unwrap().host, "a.example.com");
    assert_eq!(
        (
            named.id.as_str(),
            named.system_id.as_str(),
            named.user.as_str()
        ),
        ("BSIM-S4D_100", "S4D", "b-user")
    );
    assert_eq!(named.prefix(), "BSIM-S4D");
    assert_eq!(named.adt.clone().unwrap().host, "b.example.com");
    assert_eq!(
        rfc(&named).saprouter.as_deref(),
        Some("/H/router.example.com/S/3299")
    );
    assert!(config.is_configured("BSIM-S4D_100"));
    assert_eq!(
        config
            .start_connections(&env)
            .into_keys()
            .collect::<Vec<_>>(),
        ["BSIM-S4D_100", "S4D_100"]
    );
    assert_eq!(config.mcp_writable(), ["BSIM-S4D_100"]);
    assert_eq!(config.mcp_runnable(), ["BSIM-S4D_100"]);
    let policies = config.mcp_policies();

    assert_eq!(policies.get("bsim-s4d").unwrap().mcp_run.token(), "confirm");
    assert_eq!(policies.get("S4D").unwrap().mcp_run.token(), "off");
}

#[test]
fn an_id_outside_the_character_rule_or_a_clashing_prefix_stops_the_load() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let paths = ConfigPaths {
        connections: connections.clone(),
        local: directory.path().join("connections.local.json"),
    };
    let load = |second: &str| {
        fs::write(
            &connections,
            format!(
                r#"{{"servers":[{{"systemId":"S4D","clients":["100"]}},{{"systemId":"S4D","clients":["100"]{second}}}]}}"#
            ),
        )
        .unwrap();

        Config::load(paths.clone(), &BTreeMap::new())
    };

    for id in ["", "bsim", "BSIM.S4D"] {
        let error = load(&format!(r#","id":"{id}""#)).unwrap_err();

        assert!(
            error.ends_with(&format!(
                "id {id:?} in servers[1] must be one or more of A-Z, 0-9, _ and -"
            )),
            "{error}"
        );
    }
    let clash = load(r#","id":"S4D""#).unwrap_err();

    assert!(
        clash.ends_with("duplicate id or systemId S4D in servers[0] and servers[1]"),
        "{clash}"
    );
    load(r#","id":"BSIM_S4D-2""#).unwrap();
    // An explicit null is no id: the prefix is the systemId, so the two S4D servers clash.
    let null = load(r#","id":null"#).unwrap_err();

    assert!(
        null.ends_with("duplicate systemId S4D in servers[0] and servers[1]"),
        "{null}"
    );
}

#[test]
fn a_leading_hyphen_id_is_reached_with_conn_equals() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let local = directory.path().join("connections.local.json");
    fs::write(
        &connections,
        r#"{"servers":[{"systemId":"DEV","id":"-ALT","host":"a.example.com","port":443,"clients":["100"]}]}"#,
    )
    .unwrap();
    fs::write(
        &local,
        r#"{"-ALT_100_USER":"alt-user","-ALT_100_PASS":"alt-pass"}"#,
    )
    .unwrap();
    let env = BTreeMap::new();
    let config = Config::load(ConfigPaths { connections, local }, &env).unwrap();

    assert!(Cli::try_parse_from(["abapreach", "ping", "--conn", "-alt_100"]).is_err());
    let Command::Ping { conn, .. } = Cli::try_parse_from(["abapreach", "ping", "--conn=-alt_100"])
        .unwrap()
        .command
    else {
        panic!("not ping");
    };
    let connection = config.resolve(&conn, &env).unwrap();

    assert_eq!(
        (
            connection.id.as_str(),
            connection.system_id.as_str(),
            connection.user.as_str()
        ),
        ("-ALT_100", "DEV", "alt-user")
    );
}

#[test]
fn stops_for_bad_ids_and_missing_credentials() {
    assert_eq!(
        Config::parse_id("dev_land_100").unwrap(),
        ("DEV_LAND".to_owned(), "100".to_owned())
    );
    assert!(Config::parse_id("dev").is_err());
    assert!(Config::parse_id("dev_").is_err());
    let missing = BTreeMap::from([("DEV_100_USER".to_owned(), "user".to_owned())]);
    assert_eq!(
        Config::credentials("DEV", "100", &missing, &BTreeMap::new()).unwrap_err(),
        "missing DEV_100_PASS"
    );
    let local = BTreeMap::from([("DEV_100_PASS".to_owned(), "local-password".to_owned())]);
    assert_eq!(
        Config::credentials("DEV", "100", &missing, &local).unwrap(),
        ("user".to_owned(), "local-password".to_owned())
    );
}

/// The default location stays Python-tooling compatible on every OS: `<home>/.config/abap-rfc`.
#[test]
fn config_paths_default_under_home_when_home_is_set() {
    let paths = ConfigPaths::from_env(&BTreeMap::from([(
        "HOME".to_owned(),
        "/tmp/home".to_owned(),
    )]))
    .unwrap();

    assert_eq!(
        paths.connections,
        PathBuf::from("/tmp/home").join(".config/abap-rfc/connections.json")
    );
    assert_eq!(
        paths.local,
        PathBuf::from("/tmp/home").join(".config/abap-rfc/connections.local.json")
    );
}

/// `USERPROFILE` is the Windows home variable, and an empty `HOME` counts as absent like the other
/// key-map lookups.
#[test]
fn config_paths_use_userprofile_when_home_is_missing() {
    for env in [
        BTreeMap::from([("USERPROFILE".to_owned(), "/tmp/profile".to_owned())]),
        BTreeMap::from([
            ("HOME".to_owned(), String::new()),
            ("USERPROFILE".to_owned(), "/tmp/profile".to_owned()),
        ]),
    ] {
        let paths = ConfigPaths::from_env(&env).unwrap();

        assert_eq!(
            paths.connections,
            PathBuf::from("/tmp/profile").join(".config/abap-rfc/connections.json")
        );
        assert_eq!(
            paths.local,
            PathBuf::from("/tmp/profile").join(".config/abap-rfc/connections.local.json")
        );
    }
}

/// `ABAP_CONNECTIONS` keeps winning over a home-derived default, and `~` expands with the same
/// home rule the default uses.
#[test]
fn config_paths_prefer_abap_connections_over_the_home_default() {
    let overridden = ConfigPaths::from_env(&BTreeMap::from([
        ("HOME".to_owned(), "/tmp/home".to_owned()),
        ("ABAP_CONNECTIONS".to_owned(), "~/custom.json".to_owned()),
    ]))
    .unwrap();

    assert_eq!(
        overridden.connections,
        PathBuf::from("/tmp/home/custom.json")
    );
    assert_eq!(
        overridden.local,
        PathBuf::from("/tmp/home/connections.local.json")
    );

    let expanded = ConfigPaths::from_env(&BTreeMap::from([
        ("USERPROFILE".to_owned(), "/tmp/profile".to_owned()),
        ("ABAP_CONNECTIONS".to_owned(), "~/custom.json".to_owned()),
    ]))
    .unwrap();

    assert_eq!(
        expanded.connections,
        PathBuf::from("/tmp/profile/custom.json")
    );

    let absolute = ConfigPaths::from_env(&BTreeMap::from([
        ("HOME".to_owned(), "/tmp/home".to_owned()),
        (
            "ABAP_CONNECTIONS".to_owned(),
            "/elsewhere/connections.json".to_owned(),
        ),
    ]))
    .unwrap();

    assert_eq!(
        absolute.connections,
        PathBuf::from("/elsewhere/connections.json")
    );
    assert_eq!(
        absolute.local,
        PathBuf::from("/elsewhere/connections.local.json")
    );
}

#[test]
fn config_paths_stop_when_no_home_variable_is_set() {
    let missing = ConfigPaths::from_env(&BTreeMap::new()).unwrap_err();

    assert!(missing.contains("HOME"), "{missing}");
    assert!(missing.contains("USERPROFILE"), "{missing}");
}

#[test]
fn an_absent_local_credentials_file_has_no_permission_to_check() {
    let directory = tempfile::tempdir().unwrap();

    assert_eq!(
        local_credentials_permission(&directory.path().join("connections.local.json")),
        LocalCredentialsPermission::NotPresent
    );
}

#[cfg(unix)]
#[test]
fn local_credentials_metadata_errors_are_reported_to_doctor() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("not-a-directory");
    fs::write(&file, "not credentials").unwrap();
    let inaccessible = file.join("connections.local.json");

    let permission = local_credentials_permission(&inaccessible);

    assert!(matches!(
        permission,
        LocalCredentialsPermission::MetadataError { .. }
    ));
    assert!(
        permission
            .label()
            .starts_with("WARNING: local credentials metadata could not be read:"),
        "{}",
        permission.label()
    );
}

#[test]
fn a_platform_without_a_permission_check_reports_it_and_points_at_the_documentation() {
    let label = LocalCredentialsPermission::NotChecked.label();

    assert_eq!(
        label,
        "local credentials: permission not checked; restrict the file to a user-only ACL \
         (see docs/getting-started.md)"
    );
}

/// The rule is portable, so every OS exercises it even where the mode bits cannot be read.
#[test]
fn the_permission_rule_flags_any_group_or_other_bit() {
    assert_eq!(
        classify_credentials_mode(None),
        LocalCredentialsPermission::NotChecked
    );

    for mode in [0o600, 0o400, 0o700] {
        assert_eq!(
            classify_credentials_mode(Some(mode)),
            LocalCredentialsPermission::UserOnly,
            "{mode:04o}"
        );
    }

    for mode in [0o640, 0o604, 0o644, 0o660] {
        assert_eq!(
            classify_credentials_mode(Some(mode)),
            LocalCredentialsPermission::GroupOrOtherReadable { mode },
            "{mode:04o}"
        );
    }
}

/// Group and other must not be able to read a file that holds credentials.
#[cfg(unix)]
#[test]
fn local_credentials_permission_rejects_group_or_other_access() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let local = directory.path().join("connections.local.json");

    fs::write(&local, r#"{"DEV_100_PASS":"secret-pw"}"#).unwrap();

    for mode in [0o640, 0o604, 0o644, 0o660] {
        fs::set_permissions(&local, fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(
            local_credentials_permission(&local),
            LocalCredentialsPermission::GroupOrOtherReadable { mode },
            "{mode:04o}"
        );
    }
}

#[cfg(unix)]
#[test]
fn local_credentials_with_mode_0600_are_user_only() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let local = directory.path().join("connections.local.json");

    fs::write(&local, r#"{"DEV_100_PASS":"secret-pw"}"#).unwrap();

    for mode in [0o600, 0o400] {
        fs::set_permissions(&local, fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(
            local_credentials_permission(&local),
            LocalCredentialsPermission::UserOnly,
            "{mode:04o}"
        );
    }
}

/// The warning names the modes but never a byte of the file content.
#[test]
fn the_group_or_other_warning_names_the_mode_without_the_secret() {
    let label = LocalCredentialsPermission::GroupOrOtherReadable { mode: 0o644 }.label();

    assert!(label.starts_with("WARNING: "), "{label}");
    assert!(label.contains("0644"), "{label}");
    assert!(label.contains("docs/getting-started.md"), "{label}");
    assert!(!label.contains("secret"), "{label}");
    assert_eq!(
        LocalCredentialsPermission::UserOnly.label(),
        "local credentials: user-only permission"
    );
    assert_eq!(
        LocalCredentialsPermission::NotPresent.label(),
        "local credentials: not present"
    );
}

/// A config of two servers (`DEV_100`, `QAS_100`) with an optional `policies` object at the top
/// level and one per server; the resolve of `dev_100` then shows the effective policy.
fn policies_of(top: &str, server: &str) -> Result<String, String> {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");

    fs::write(
        &connections,
        format!(
            concat!(
                r#"{{"servers":[{{"systemId":"DEV","host":"example.com","port":443,"#,
                r#""clients":["100"],"rfc":{{"ashost":"example.com","sysnr":"00"}}{server}}}]{top}}}"#,
            ),
            server = server,
            top = top
        ),
    )
    .unwrap();
    let env = BTreeMap::from([
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "password".to_owned()),
    ]);
    let connection = Config::load(
        ConfigPaths {
            connections,
            local: directory.path().join("connections.local.json"),
        },
        &env,
    )?
    .resolve("dev_100", &env)?;

    Ok(connection.policies.foreign_inactive.token().to_owned())
}

#[test]
fn the_foreign_inactive_policy_defaults_to_reject_without_a_policies_block() {
    assert_eq!(policies_of("", "").unwrap(), "reject");
    assert_eq!(policies_of(r#","policies":{}"#, "").unwrap(), "reject");
}

#[test]
fn the_top_level_policy_applies_and_a_server_policy_overrides_it() {
    assert_eq!(
        policies_of(r#","policies":{"foreign_inactive":"allow"}"#, "").unwrap(),
        "allow"
    );
    assert_eq!(
        policies_of(
            r#","policies":{"foreign_inactive":"allow"}"#,
            r#","policies":{"foreign_inactive":"ask"}"#
        )
        .unwrap(),
        "ask"
    );
    assert_eq!(
        policies_of(
            r#","policies":{"foreign_inactive":"ask"}"#,
            r#","policies":{}"#
        )
        .unwrap(),
        "ask"
    );
}

#[test]
fn an_unknown_policy_name_or_value_stops_at_load() {
    let unknown_value = policies_of(r#","policies":{"foreign_inactive":"maybe"}"#, "").unwrap_err();
    let unknown_name = policies_of(r#","policies":{"other_guard":"reject"}"#, "").unwrap_err();
    let unknown_server_name =
        policies_of("", r#","policies":{"other_guard":"reject"}"#).unwrap_err();

    for message in [unknown_value, unknown_name, unknown_server_name] {
        assert!(message.starts_with("cannot parse"), "{message}");
    }

    assert!(
        policies_of(r#","policies":{"foreign_inactive":"maybe"}"#, "")
            .unwrap_err()
            .contains("unknown variant `maybe`")
    );
}

/// One config of two systems: `DEV` has a plain route in `rfc.saprouter` and two clients, `QAS`
/// has no route at all. Both systems have a credentials entry for client `100`.
fn saprouter_config(directory: &Path) -> (ConfigPaths, BTreeMap<String, String>) {
    let connections = directory.join("connections.json");
    let local = directory.join("connections.local.json");
    let config = r#"{"servers":[
        {"systemId":"DEV","host":"example.com","port":443,"clients":["100","200"],
         "rfc":{"ashost":"example.com","sysnr":"00","saprouter":"/H/config.example.com/S/3299"}},
        {"systemId":"QAS","clients":["100"],"rfc":{"ashost":"example.com","sysnr":"02"}}]}"#;
    fs::write(&connections, config).unwrap();
    let env = BTreeMap::from([
        ("DEV_100_USER".to_owned(), "dev-user".to_owned()),
        ("DEV_100_PASS".to_owned(), "dev-password".to_owned()),
        ("DEV_200_USER".to_owned(), "dev-user".to_owned()),
        ("DEV_200_PASS".to_owned(), "dev-password".to_owned()),
        ("QAS_100_USER".to_owned(), "qas-user".to_owned()),
        ("QAS_100_PASS".to_owned(), "qas-password".to_owned()),
    ]);

    (ConfigPaths { connections, local }, env)
}

fn resolve_route(
    paths: ConfigPaths,
    env: &BTreeMap<String, String>,
    connection_id: &str,
) -> (Option<String>, Option<SaprouterSource>) {
    let connection = Config::load(paths, env)
        .unwrap()
        .resolve(connection_id, env)
        .unwrap();

    (
        rfc(&connection).saprouter.clone(),
        connection.saprouter_source,
    )
}

#[test]
fn the_system_route_comes_from_env_then_local_then_config() {
    let directory = tempfile::tempdir().unwrap();
    let (paths, mut env) = saprouter_config(directory.path());

    fs::write(
        &paths.local,
        concat!(
            r#"{"DEV_SAPROUTER":"/H/local.example.com/S/3299/W/local-secret","#,
            r#""QAS_SAPROUTER":"/H/qas-local.example.com/S/3299"}"#,
        ),
    )
    .unwrap();
    env.insert(
        "DEV_SAPROUTER".to_owned(),
        "/H/env.example.com/S/3299/W/env-secret".to_owned(),
    );

    for client in ["dev_100", "dev_200"] {
        assert_eq!(
            resolve_route(paths.clone(), &env, client),
            (
                Some("/H/env.example.com/S/3299/W/env-secret".to_owned()),
                Some(SaprouterSource::Environment)
            ),
            "{client}"
        );
    }

    env.remove("DEV_SAPROUTER");
    assert_eq!(
        resolve_route(paths.clone(), &env, "dev_200"),
        (
            Some("/H/local.example.com/S/3299/W/local-secret".to_owned()),
            Some(SaprouterSource::LocalFile)
        )
    );
    assert_eq!(
        resolve_route(paths.clone(), &env, "qas_100"),
        (
            Some("/H/qas-local.example.com/S/3299".to_owned()),
            Some(SaprouterSource::LocalFile)
        )
    );

    fs::write(&paths.local, "{}").unwrap();
    assert_eq!(
        resolve_route(paths.clone(), &env, "dev_100"),
        (
            Some("/H/config.example.com/S/3299".to_owned()),
            Some(SaprouterSource::ConfigFile)
        )
    );
    assert_eq!(resolve_route(paths, &env, "qas_100"), (None, None));
}

#[test]
fn secrets_hide_the_password_the_route_and_only_its_host_and_password_fragments() {
    let mut connection = Connection::test_insecure();

    connection.password = "password-x".to_owned();

    assert_eq!(connection.secrets(), ["password-x"]);

    let route = "/H/router.example.com/S/3299/H/ab/W/secret";

    rfc_mut(&mut connection).saprouter = Some(route.to_owned());

    // Only the value after an `H` or `W` marker counts, and only from three characters on: the
    // port after `S` and the short value after `H` stay readable. Longest first.
    assert_eq!(
        connection.secrets(),
        [route, "router.example.com", "password-x", "secret"]
    );
}

/// `test_insecure` with distinct ADT and RFC hosts and a route through `router`.
fn routed(route: &str) -> Connection {
    let mut connection = Connection::test_insecure();

    connection.password = "password-x".to_owned();
    connection.adt.as_mut().unwrap().host = "adt.example.com".to_owned();
    rfc_mut(&mut connection).ashost = "rfc.example.com".to_owned();
    rfc_mut(&mut connection).saprouter = Some(route.to_owned());
    connection
}

#[test]
fn a_route_fragment_equal_to_the_adt_host_is_not_a_secret() {
    let route = "/H/adt.example.com/S/3299/H/gateway.example.com/S/3299";
    let connection = routed(route);

    assert_eq!(
        connection.secrets(),
        [route, "gateway.example.com", "password-x"]
    );
}

#[test]
fn a_route_fragment_equal_to_the_ashost_is_not_a_secret() {
    let route = "/H/rfc.example.com/S/3299/W/gateway.example.com";
    let connection = routed(route);

    assert_eq!(
        connection.secrets(),
        [route, "gateway.example.com", "password-x"]
    );
}

#[test]
fn the_host_match_of_a_route_fragment_ignores_ascii_case() {
    let route = "/H/ADT.Example.COM/S/3299/H/RFC.EXAMPLE.com/S/3299";
    let connection = routed(route);

    assert_eq!(connection.secrets(), [route, "password-x"]);
}

#[test]
fn the_full_route_stays_a_secret_when_every_fragment_is_a_server_host() {
    let route = "/H/adt.example.com/S/3299";
    let connection = routed(route);

    assert_eq!(connection.secrets(), [route, "password-x"]);
    assert!(connection.holds_secret(route));
}

#[test]
fn a_text_that_quotes_the_adt_url_holds_no_secret_when_only_the_host_matches() {
    let connection = routed("/H/adt.example.com/S/3299");
    let error = "GET https://adt.example.com:443/sap/bc/adt/discovery failed: timed out";

    assert!(!connection.holds_secret(error));
    assert!(connection.holds_secret("/H/adt.example.com/S/3299"));
    assert!(connection.holds_secret("password-x"));
}

#[test]
fn a_router_host_that_is_no_server_host_is_still_guarded() {
    let connection = routed("/H/adt.example.com/S/3299/H/gateway.example.com/S/3299");

    assert!(connection.holds_secret("via gateway.example.com"));
    assert!(!connection.holds_secret("to adt.example.com"));
}

/// The effective policies of `DEV_100` for a config with optional top-level and server policies.
fn effective(top: &str, server: &str) -> Result<abapreach::policy::Policies, String> {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");

    fs::write(
        &connections,
        format!(
            concat!(
                r#"{{"servers":[{{"systemId":"DEV","host":"example.com","port":443,"#,
                r#""clients":["100"],"rfc":{{"ashost":"example.com","sysnr":"00"}}{server}}}]{top}}}"#,
            ),
            server = server,
            top = top
        ),
    )
    .unwrap();
    let env = BTreeMap::from([
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "password".to_owned()),
    ]);

    Ok(Config::load(
        ConfigPaths {
            connections,
            local: directory.path().join("connections.local.json"),
        },
        &env,
    )?
    .resolve("dev_100", &env)?
    .policies)
}

#[test]
fn read_table_denied_defaults_to_the_eight_tables_and_mcp_write_to_off() {
    let policies = effective("", "").unwrap();

    assert_eq!(policies.read_table_denied.len(), 8);
    assert_eq!(policies.mcp_write.token(), "off");
    assert!(policies.is_read_table_denied("USR02"));
    assert!(policies.is_read_table_denied("ssf_pse_d"));
    assert!(!policies.is_read_table_denied("T001"));
    assert!(policies.missing_default_denied().is_empty());
}

#[test]
fn read_table_denied_is_inherited_overridden_and_may_be_empty() {
    let top = r#","policies":{"read_table_denied":["Bseg"]}"#;

    // The top-level list replaces the default (it does not extend it), matched case-insensitively.
    let policies = effective(top, "").unwrap();
    assert!(policies.is_read_table_denied("BSEG") && policies.is_read_table_denied("bseg"));
    assert!(!policies.is_read_table_denied("USR02"));
    // A server list overrides the top-level one; a server block without the key inherits it.
    let overridden = effective(top, r#","policies":{"read_table_denied":["lfa1"]}"#).unwrap();
    assert!(overridden.is_read_table_denied("LFA1") && !overridden.is_read_table_denied("BSEG"));
    assert!(
        effective(top, r#","policies":{}"#)
            .unwrap()
            .is_read_table_denied("BSEG")
    );
    // An explicit empty list denies nothing, also as a server override of a non-empty list.
    let empty = effective(r#","policies":{"read_table_denied":[]}"#, "").unwrap();
    assert!(empty.read_table_denied.is_empty() && !empty.is_read_table_denied("USR02"));
    assert!(
        effective(top, r#","policies":{"read_table_denied":[]}"#)
            .unwrap()
            .read_table_denied
            .is_empty()
    );
}

#[test]
fn mcp_write_accepts_off_confirm_and_token_and_inherits() {
    for value in ["off", "confirm", "token"] {
        let top = format!(r#","policies":{{"mcp_write":"{value}"}}"#);

        assert_eq!(effective(&top, "").unwrap().mcp_write.token(), value);
    }

    let top = r#","policies":{"mcp_write":"token"}"#;

    assert_eq!(
        effective(top, r#","policies":{"mcp_write":"confirm"}"#)
            .unwrap()
            .mcp_write
            .token(),
        "confirm"
    );
    assert_eq!(
        effective(top, r#","policies":{}"#)
            .unwrap()
            .mcp_write
            .token(),
        "token"
    );
}

#[test]
fn malformed_new_policies_stop_at_load() {
    for top in [
        r#","policies":{"mcp_write":"always"}"#,
        r#","policies":{"mcp_write":true}"#,
        r#","policies":{"read_table_denied":"USR02"}"#,
        r#","policies":{"read_table_denied":[1]}"#,
    ] {
        let message = effective(top, "").unwrap_err();

        assert!(message.starts_with("cannot parse"), "{top}: {message}");
    }
}

#[test]
fn the_mcp_snapshot_maps_ask_to_reject_and_ignores_later_edits() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let paths = ConfigPaths {
        connections: connections.clone(),
        local: directory.path().join("connections.local.json"),
    };
    let write = |policies: &str| {
        fs::write(
            &connections,
            format!(
                r#"{{"policies":{policies},"servers":[{{"systemId":"DEV","clients":["100"],"rfc":{{"ashost":"example.com","sysnr":"00"}}}}]}}"#
            ),
        )
        .unwrap();
    };
    let env = BTreeMap::new();

    write(r#"{"foreign_inactive":"ask","mcp_write":"confirm"}"#);
    let snapshot = Config::load(paths.clone(), &env).unwrap().mcp_policies();
    write(r#"{"foreign_inactive":"allow","mcp_write":"token","read_table_denied":[]}"#);

    let policies = snapshot.get("dev").unwrap();
    assert_eq!(policies.foreign_inactive.token(), "reject");
    assert_eq!(policies.mcp_write.token(), "confirm");
    assert!(policies.is_read_table_denied("USR02"));
    assert!(snapshot.get("QAS").is_none());
    // The next start sees the edit.
    let next = Config::load(paths, &env).unwrap().mcp_policies();
    assert_eq!(next.get("DEV").unwrap().foreign_inactive.token(), "allow");
    assert_eq!(next.get("DEV").unwrap().mcp_write.token(), "token");
}

#[test]
fn writes_are_offered_only_when_some_server_allows_them() {
    let offered = |policies: &[&str]| {
        let directory = tempfile::tempdir().unwrap();
        let connections = directory.path().join("connections.json");
        let servers: Vec<String> = policies
            .iter()
            .enumerate()
            .map(|(index, policy)| {
                format!(
                    r#"{{"systemId":"S{index}","clients":["100"],"rfc":{{"ashost":"example.com","sysnr":"00"}}{policy}}}"#
                )
            })
            .collect();

        fs::write(
            &connections,
            format!(r#"{{"servers":[{}]}}"#, servers.join(",")),
        )
        .unwrap();

        Config::load(
            ConfigPaths {
                connections,
                local: directory.path().join("connections.local.json"),
            },
            &BTreeMap::new(),
        )
        .unwrap()
        .mcp_policies()
        .write_offered()
    };
    let off = r#","policies":{"mcp_write":"off"}"#;
    let confirm = r#","policies":{"mcp_write":"confirm"}"#;
    let token = r#","policies":{"mcp_write":"token"}"#;

    // Absent means off.
    assert!(!offered(&[""]));
    assert!(!offered(&[off, ""]));
    assert!(offered(&[confirm]));
    assert!(offered(&[token]));
    // One server that writes is enough, wherever it stands in the list.
    assert!(offered(&[off, token]));
    assert!(offered(&[confirm, off]));
    assert!(offered(&[confirm, token]));
}

#[test]
fn a_server_without_an_rfc_block_resolves_as_adt_only() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let config =
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"]}]}"#;
    fs::write(&connections, config).unwrap();
    let env = BTreeMap::from([
        ("DEV_100_USER".to_owned(), "dev-user".to_owned()),
        ("DEV_100_PASS".to_owned(), "dev-password".to_owned()),
    ]);
    let adt_only = Config::load(
        ConfigPaths {
            connections,
            local: directory.path().join("connections.local.json"),
        },
        &env,
    )
    .unwrap()
    .resolve("dev_100", &env)
    .unwrap();

    assert!(adt_only.adt.is_some());
    assert!(adt_only.rfc.is_none());
    assert_eq!(adt_only.saprouter_source, None);
    assert_eq!(adt_only.hosts(), ["example.com"]);
}

#[test]
fn a_server_with_neither_backend_stops_at_resolve() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let config = r#"{"servers":[{"systemId":"DEV","clients":["100"]}]}"#;
    fs::write(&connections, config).unwrap();
    let env = BTreeMap::from([
        ("DEV_100_USER".to_owned(), "dev-user".to_owned()),
        ("DEV_100_PASS".to_owned(), "dev-password".to_owned()),
    ]);
    let config = Config::load(
        ConfigPaths {
            connections,
            local: directory.path().join("connections.local.json"),
        },
        &env,
    )
    .unwrap();
    let error = config.resolve("dev_100", &env).unwrap_err();

    assert!(error.contains("neither"), "{error}");
}

#[test]
fn the_run_keys_default_to_plan_with_mcp_closed() {
    let policies = effective("", "").unwrap();

    assert_eq!(policies.run.token(), "plan");
    assert_eq!(policies.mcp_run.token(), "off");
    assert_eq!(policies.mcp_run_snippet.token(), "off");
    assert!(policies.mcp_run_allow.is_empty());
}

#[test]
fn the_run_policies_display_as_their_tokens() {
    assert_eq!(McpRun::Off.to_string(), "off");
    assert_eq!(McpRun::Confirm.to_string(), "confirm");
    assert_eq!(McpRunSnippet::Off.to_string(), "off");
    assert_eq!(McpRunSnippet::On.to_string(), "on");
}

#[test]
fn the_run_keys_read_their_values_and_a_server_overrides_single_keys() {
    let top = r#","policies":{"run":"direct","mcp_run":"confirm","mcp_run_allow":[" clas:zcl_a ","PROG:ZCL_B",""],"mcp_run_snippet":"on"}"#;
    let policies = effective(top, "").unwrap();

    assert_eq!(policies.run.token(), "direct");
    assert_eq!(policies.mcp_run.token(), "confirm");
    assert_eq!(policies.mcp_run_snippet.token(), "on");
    assert_eq!(policies.mcp_run_allow, ["CLAS:ZCL_A", "PROG:ZCL_B"]);
    assert!(policies.is_run_allowed("prog", "zcl_b"));
    assert!(!policies.is_run_allowed("PROG", "ZCL_B2"));
    // An entry names one type: `CLAS:ZCL_A` does not allow the report or the group of that name.
    assert!(policies.is_run_allowed("CLAS", "ZCL_A"));
    assert!(!policies.is_run_allowed("PROG", "ZCL_A"));
    assert!(!policies.is_run_allowed("FUGR", "ZCL_A"));

    let overridden = effective(
        top,
        r#","policies":{"run":"off","mcp_run_allow":[],"mcp_run_snippet":"off"}"#,
    )
    .unwrap();

    assert_eq!(overridden.run.token(), "off");
    // Kept from the top level.
    assert_eq!(overridden.mcp_run.token(), "confirm");
    assert!(overridden.mcp_run_allow.is_empty());
    assert_eq!(overridden.mcp_run_snippet.token(), "off");

    let kept = effective(top, r#","policies":{"run":"plan"}"#).unwrap();

    assert_eq!(kept.run.token(), "plan");
    assert_eq!(kept.mcp_run_allow, ["CLAS:ZCL_A", "PROG:ZCL_B"]);
}

#[test]
fn an_mcp_run_allow_entry_without_a_type_stops_the_load_with_the_form_to_write() {
    for (bad, needle) in [
        (
            r#","policies":{"mcp_run_allow":["ZCL_A"]}"#,
            "has no object type",
        ),
        (
            r#","policies":{"mcp_run_allow":["CLAS:ZCL_A","ZREPORT"]}"#,
            "ZREPORT",
        ),
        (
            r#","policies":{"mcp_run_allow":["DTEL:ZX"]}"#,
            "CLAS, PROG, FUGR or FUNC",
        ),
        (r#","policies":{"mcp_run_allow":["CLAS:"]}"#, "has no name"),
        (
            r#","policies":{"mcp_run_allow":[":ZCL_A"]}"#,
            "CLAS, PROG, FUGR or FUNC",
        ),
    ] {
        let top = effective(bad, "").unwrap_err();
        let server = effective("", bad).unwrap_err();

        assert!(top.contains("policies") && top.contains(needle), "{top}");
        assert!(top.contains("CLAS:ZCL_TEST"), "{top}");
        assert!(
            server.contains("servers[0].policies") && server.contains(needle),
            "{server}"
        );
    }

    let good = effective(
        r#","policies":{"mcp_run_allow":["fugr:zgroup","Prog:ZREP"]}"#,
        "",
    )
    .unwrap();

    assert_eq!(good.mcp_run_allow, ["FUGR:ZGROUP", "PROG:ZREP"]);
}

#[test]
fn a_func_entry_of_mcp_run_allow_loads_and_allows_only_func() {
    let policies = effective(r#","policies":{"mcp_run_allow":["FUNC:Z_FM"]}"#, "").unwrap();

    assert_eq!(policies.mcp_run_allow, ["FUNC:Z_FM"]);
    assert!(policies.is_run_allowed("FUNC", "Z_FM"));
    assert!(!policies.is_run_allowed("FUGR", "Z_FM"));
    assert!(!policies.is_run_allowed("PROG", "Z_FM"));
}

#[test]
fn an_mcp_run_allow_name_that_is_a_pattern_or_malformed_stops_the_load() {
    let long_class = format!("CLAS:Z{}", "A".repeat(30));
    let long_report = format!("PROG:Z{}", "A".repeat(40));
    let long_group = format!("FUGR:Z{}", "A".repeat(26));
    let long_function = format!("FUNC:Z{}", "A".repeat(30));

    for (entry, needle) in [
        ("CLAS:ZCL_*", "pattern character"),
        ("PROG:Z%", "pattern character"),
        ("FUGR:ZG?", "pattern character"),
        ("CLAS:Z*", "pattern character"),
        ("CLAS:ZCL A", "blank"),
        ("PROG:ZREP X", "blank"),
        (long_class.as_str(), "at most 30"),
        (long_report.as_str(), "at most 40"),
        (long_group.as_str(), "at most 26"),
        (long_function.as_str(), "at most 30"),
        ("CLAS:1ZCL", "invalid name"),
        ("CLAS:ZCL-A", "invalid name"),
        ("PROG:ZREP.", "invalid name"),
        ("CLAS:ZCL\u{c4}", "invalid name"),
    ] {
        let bad = format!(r#","policies":{{"mcp_run_allow":["{entry}"]}}"#);
        let top = effective(&bad, "").unwrap_err();
        let server = effective("", &bad).unwrap_err();

        assert!(
            top.contains("mcp_run_allow") && top.contains(needle),
            "{entry}: {top}"
        );
        assert!(
            server.contains("servers[0].policies") && server.contains(needle),
            "{entry}: {server}"
        );
    }

    // Exact names of the longest allowed length and a namespaced name load.
    let good = effective(
        &format!(
            r#","policies":{{"mcp_run_allow":["clas:{}","PROG:/ns/zrep","FUGR:{}","FUNC:{}"]}}"#,
            "A".repeat(30),
            "G".repeat(26),
            "F".repeat(30)
        ),
        "",
    )
    .unwrap();

    assert_eq!(good.mcp_run_allow.len(), 4);
    assert_eq!(good.mcp_run_allow[1], "PROG:/NS/ZREP");
    assert_eq!(good.mcp_run_allow[3], format!("FUNC:{}", "F".repeat(30)));
}

#[test]
fn write_is_on_by_default_inherits_and_reaches_the_mcp_snapshot() {
    assert_eq!(effective("", "").unwrap().write, WritePolicy::On);
    assert_eq!(
        effective(r#","policies":{"write":"on"}"#, "")
            .unwrap()
            .write,
        WritePolicy::On
    );

    let overridden = effective(
        r#","policies":{"write":"on"}"#,
        r#","policies":{"write":"off"}"#,
    )
    .unwrap();
    assert_eq!(overridden.write, WritePolicy::Off);
    assert_eq!(
        effective("", r#","policies":{"write":"off"}"#)
            .unwrap()
            .write,
        WritePolicy::Off
    );

    let error = effective(r#","policies":{"write":true}"#, "").unwrap_err();
    assert!(error.starts_with("cannot parse"), "{error}");

    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    fs::write(
        &connections,
        r#"{"policies":{"write":"on"},"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"},"policies":{"write":"off"}}]}"#,
    )
    .unwrap();
    let snapshot = Config::load(
        ConfigPaths {
            connections,
            local: directory.path().join("connections.local.json"),
        },
        &BTreeMap::new(),
    )
    .unwrap()
    .mcp_policies();

    assert_eq!(snapshot.get("DEV").unwrap().write, WritePolicy::Off);
}

#[test]
fn a_write_key_outside_the_policies_block_stops_the_load() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let paths = ConfigPaths {
        connections: connections.clone(),
        local: directory.path().join("connections.local.json"),
    };
    let loads = |config: &str| {
        fs::write(&connections, config).unwrap();
        Config::load(paths.clone(), &BTreeMap::new()).unwrap_err()
    };

    for value in [r#""off""#, r#""on""#, "true", "null", r#"{"write":"off"}"#] {
        let top = format!(
            r#"{{"write":{value},"servers":[{{"systemId":"DEV","clients":["100"],"rfc":{{"ashost":"example.com","sysnr":"00"}}}}]}}"#
        );
        assert_eq!(
            loads(&top),
            format!(
                "{}: write: move it to policies.write",
                connections.display()
            ),
            "{value}"
        );

        let server = format!(
            r#"{{"servers":[{{"systemId":"DEV","clients":["100"],"write":{value},"rfc":{{"ashost":"example.com","sysnr":"00"}}}}]}}"#
        );
        assert_eq!(
            loads(&server),
            format!(
                "{}: servers[0].write: move it to servers[0].policies.write",
                connections.display()
            ),
            "{value}"
        );
    }
}

#[test]
fn an_unknown_run_value_stops_the_load_and_mcp_counts_direct_as_plan() {
    for bad in [
        r#","policies":{"run":"always"}"#,
        r#","policies":{"mcp_run":"token"}"#,
        r#","policies":{"mcp_run_snippet":"confirm"}"#,
        r#","policies":{"mcp_run_allow":"ZCL_A"}"#,
    ] {
        assert!(effective(bad, "").is_err(), "{bad}");
    }

    let direct = effective(r#","policies":{"run":"direct"}"#, "").unwrap();

    assert_eq!(direct.run.token(), "direct");
    assert_eq!(direct.for_mcp().run.token(), "plan");
}

#[test]
fn the_mcp_snapshot_offers_run_only_where_both_keys_allow_it() {
    let directory = tempfile::tempdir().unwrap();
    let connections = directory.path().join("connections.json");
    let env = BTreeMap::new();
    let load = |text: &str| {
        fs::write(&connections, text).unwrap();

        Config::load(
            ConfigPaths {
                connections: connections.clone(),
                local: directory.path().join("connections.local.json"),
            },
            &env,
        )
        .unwrap()
    };
    let server = |id: &str, policies: &str| {
        format!(
            r#"{{"systemId":"{id}","host":"example.com","port":443,"clients":["100"]{policies}}}"#
        )
    };

    let closed = load(&format!(r#"{{"servers":[{}]}}"#, server("DEV", "")));

    assert!(!closed.mcp_policies().run_offered());
    assert!(closed.mcp_runnable().is_empty());

    let confirm = r#","policies":{"mcp_run":"confirm"}"#;
    let off = r#","policies":{"mcp_run":"confirm","run":"off"}"#;
    let mixed = load(&format!(
        r#"{{"servers":[{},{},{}]}}"#,
        server("DEV", confirm),
        server("QAS", off),
        server("PRD", "")
    ));

    assert!(mixed.mcp_policies().run_offered());
    assert_eq!(mixed.mcp_runnable(), ["DEV_100"]);

    // A server that was absent at the start gets nothing.
    let absent = mixed.mcp_policies();
    let absent = absent.absent();

    assert_eq!(absent.mcp_run.token(), "off");
    assert!(absent.mcp_run_allow.is_empty());
    assert_eq!(absent.mcp_run_snippet.token(), "off");

    let only_off = load(&format!(r#"{{"servers":[{}]}}"#, server("QAS", off)));

    assert!(!only_off.mcp_policies().run_offered());
}
