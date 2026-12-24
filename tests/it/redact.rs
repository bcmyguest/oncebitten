use std::path::Path;

use oncebitten::capture::run;
use oncebitten::evidence;
use oncebitten::redact::redact;
use oncebitten::signal::{Signal, REPEAT_FAILURE, TOOL_FAILURE};
use oncebitten::store::{NewEvent, Outcome, Store};
use tempfile::TempDir;

/// Made up here, so no scanner takes this file for a leak.
const SECRET: &str = "Hunter2Hunter2Hunter2Hunter2Hunter2Hunter2";

fn assert_hidden(text: &str) {
    let hidden = redact(text);
    assert!(!hidden.contains("unter2"), "{text} became {hidden}");
    assert!(hidden.contains("[redacted]"), "{text} became {hidden}");
    assert_eq!(redact(&hidden), hidden, "a second pass changed the text");
}

fn failure(id: &str, command: &str) -> String {
    serde_json::json!({
        "session_id": "s",
        "cwd": "/nowhere",
        "hook_event_name": "PostToolUseFailure",
        "tool_name": "Bash",
        "tool_use_id": id,
        "tool_input": {"command": command},
    })
    .to_string()
}

fn stored_text(db: &Path) -> String {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.query_row(
        "SELECT (SELECT group_concat(summary) FROM events) || (SELECT group_concat(detail) FROM signals)",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

#[test]
fn tokens_with_a_known_format_are_hidden() {
    for prefix in [
        "ghp_",
        "ghu_",
        "ghs_",
        "ghr_",
        "rk_test_",
        "gho_",
        "github_pat_",
        "glpat-",
        "glrt-",
        "gldt-",
        "glptt-",
        "glcbt-",
        "glft-",
        "glsoat-",
        "glagent-",
        "gloas-",
        "glimt-",
        "glffct-",
        "ya29.",
        "xoxb-",
        "sk-",
        "sk-ant-api03-",
        "sk_live_",
        "hf_",
        "hooks.slack.com/services/",
    ] {
        assert_hidden(&format!("echo {prefix}{SECRET} | cat"));
    }
    assert_hidden(&format!("echo npm_{}", &SECRET[..36]));
    assert_hidden(&format!("echo cio{}", &SECRET[..32]));
    assert_hidden(&format!("echo AIza{}", &SECRET[..35]));
    assert_hidden(&format!("echo pypi-{SECRET}{SECRET}"));
    assert_hidden(&format!("echo eyJ{SECRET}.{SECRET}.{SECRET}"));
    assert_eq!(
        redact(&format!("echo AKIA{}", "A1".repeat(8))),
        "echo [redacted]"
    );
}

#[test]
fn private_key_blocks_are_hidden_even_when_cut_off() {
    let begin = format!("-----BEGIN OPENSSH {} KEY-----", "PRIVATE");
    let end = format!("-----END OPENSSH {} KEY-----", "PRIVATE");
    assert_eq!(
        redact(&format!("cat <<E\n{begin}\n{SECRET}\n{end}\nE")),
        "cat <<E\n[redacted]\nE"
    );
    assert_hidden(&format!("cat <<E\n{begin}\n{SECRET}"));
}

#[test]
fn values_a_label_gives_away_are_hidden() {
    for text in [
        "API_TOKEN=hunter2 cargo publish",
        "export DB_PASSWORD='hunter2 hunter2'",
        "deploy --password hunter2 --region eu",
        "deploy --api-key=hunter2",
        "curl 'https://example.com/?access_token=hunter2&page=2'",
        r#"curl -d '{"password": "hunter2"}' example.com"#,
        r#"curl -d '{"password":"hunter2"}' example.com"#,
        r#"curl -d "{\"client_secret\":\"hunter2\"}" example.com"#,
        "curl -H 'Authorization: Bearer hunter2' example.com",
        "curl -H 'Authorization: Basic hunter2' example.com",
        "curl -H 'X-Api-Key: hunter2' example.com",
        "curl -H 'Cookie: session=hunter2; b=hunter2' example.com",
        "curl -s -u ada:hunter2 example.com",
        "git clone https://ada:hunter2@example.com/app.git",
    ] {
        assert_hidden(text);
    }
    assert_eq!(
        redact("curl -H Cookie:\\ a=hunter2 localhost && cargo test"),
        "curl -H Cookie:[redacted]&& cargo test"
    );
    assert_eq!(
        redact("deploy --password hunter2 --region eu"),
        "deploy --password [redacted] --region eu"
    );
}

#[test]
fn commands_without_a_secret_stay_as_they_are() {
    for text in [
        "cargo test token::expiry -- --nocapture",
        "git checkout -- src/token.rs",
        "git show 3f786850e387550fdab836ed7e6dc881de23001b",
        "docker login --password-stdin example.com",
        "docker run -u 1000:1000 app",
        "curl -H \"Authorization: Bearer $TOKEN\" http://localhost:8080/a",
        "API_TOKEN=$(pass show api) make deploy",
        "deploy --token \"$TOKEN\"",
        "llm --max-tokens 100",
        "npm token list",
        "ssh git@example.com",
    ] {
        assert_eq!(redact(text), text);
    }
}

#[test]
fn passwords_given_as_command_flags_are_hidden() {
    for text in [
        "mysql -u root -pHunter2secret db",
        "mysql -uroot -p'Hunter2 secret' db",
        "mysql -uroot \"-pHunter2\" db",
        "mysql -e 'select 1; select 2' -pHunter2",
        "mysql -u root \\\n  -pHunter2 db",
        "/usr/bin/mysqldump -h db -pHunter2 --all-databases > all.sql",
        "mariadb-dump -pHunter2 app",
        "docker exec db mysql -uroot -pHunter2",
        "docker run -p 80:80 app && mysqladmin -pHunter2 ping",
        "docker run --name mysql -p3306:3306 mysql:8 mysql -pHunter2",
        "bash -c \"mysql -pHunter2 db\"",
        "mysql -u root --password=Hunter2 db",
        "createuser --password Hunter2",
        "redis-cli --pass Hunter2 ping",
        "redis-cli -a Hunter2 ping",
        "mongosh -u root -p Hunter2",
        "docker login -u ada -p Hunter2 example.com",
        "sshpass -p Hunter2 ssh -p 22 example.com",
        "sshpass -v -pHunter2 ssh example.com",
        "PGPASSWORD=Hunter2 psql -h db",
        "MYSQL_PWD=Hunter2 mysql db",
        "mysql -u root '-pmy Hunter2' db",
        "mysql \"-pmy Hunter2\" db",
        "docker exec db sh -c 'mysql -pHunter2 app'",
        "curl -u ada:Hunter2 example.com",
        "curl -uada:Hunter2 example.com",
        "curl -sSu ada:Hunter2 example.com",
        "curl -u 'ada:my Hunter2' example.com",
        "curl -H 'a: b; c' --user ada:Hunter2 example.com",
        "curl --proxy-user ada:Hunter2 example.com",
        "psql postgres://ada:Hunter2@db/app",
    ] {
        assert_hidden(text);
    }
    assert_eq!(
        redact("mysql -u root -pHunter2secret db"),
        "mysql -u root -p[redacted] db"
    );
    assert_eq!(
        redact("sshpass -p Hunter2 ssh -p 22 example.com"),
        "sshpass -p [redacted] ssh -p 22 example.com"
    );
}

#[test]
fn flags_that_only_look_like_a_password_stay() {
    for text in [
        "mkdir -p dir",
        "mkdir -p mysql/data && ls -la",
        "ssh -p 22 example.com",
        "sshpass -e ssh -p 22 example.com",
        "sshpass -f file ssh -p 22 example.com",
        "docker run -p 80:80 app",
        "docker run --name mysql -p 3306:3306 mysql:8",
        "docker run --name mysql -p3306:3306 mysql:8",
        "docker run --name mongo -p 127.0.0.1:27017:27017 mongo",
        "docker run --name mongo -p \"27017:27017\" mongo:7",
        "docker run --name mongo -p '27017:27017' mongo:7",
        "docker run --name mongo -p 27017-27019:27017-27019 mongo:7",
        "mongosh -u admin -p --authenticationDatabase admin",
        "mongosh -u admin -p\nls -la",
        "cd mongo\nmkdir -p data",
        "find /var/lib/mysql -perm 644",
        "find /srv/mongo -path x",
        "tool --password\nls -la",
        "kubectl logs mongo -p -c app",
        "docker login example.com && docker run -p 80:80 app",
        "mysql -u root -p app",
        "mysql -h db -P3306 app",
        "mysql -uroot -p\"$PASS\" app",
        "psql -p 5432 app",
        "curl -sS -o out:put example.com",
        "docker run -u 1000:1000 app",
        "tool --bypass cache --pass-through x",
        "cp -pr a b",
        "npx playwright test -p chromium",
    ] {
        assert_eq!(redact(text), text);
    }
}

#[test]
fn a_captured_secret_is_never_stored_and_the_repeat_still_counts() {
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("events.db");
    let command = "API_TOKEN=hunter2 cargo publish";
    run("claude", &failure("a", command), &db, 1).unwrap();
    run("claude", &failure("b", command), &db, 2).unwrap();
    let text = stored_text(&db);
    assert!(!text.contains("hunter2"), "{text}");
    let store = Store::open(&db).unwrap();
    let history = store.session_history("claude", "s", 10).unwrap();
    assert_eq!(history[0].summary, "API_TOKEN=[redacted] cargo publish");
    let repeats: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM signals WHERE kind = ?1",
            [REPEAT_FAILURE],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(repeats, 1);
}

#[test]
fn the_store_hides_secrets_whoever_records_the_event() {
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("events.db");
    let event = NewEvent {
        ts: 1,
        host: "review".to_string(),
        session_id: "s".to_string(),
        repo: None,
        kind: "review-comment".to_string(),
        tool: None,
        summary: "do not commit password=hunter2".to_string(),
    };
    let signal = Signal {
        kind: TOOL_FAILURE,
        detail: "password=hunter2".to_string(),
    };
    Store::open(&db).unwrap().record(&event, &[signal]).unwrap();
    let text = stored_text(&db);
    assert!(!text.contains("hunter2"), "{text}");
    assert_eq!(text.matches("[redacted]").count(), 2);
}

#[test]
fn deciding_an_event_saved_before_redaction_hides_its_secret_in_the_record() {
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("events.db");
    let store = Store::open(&db).unwrap();
    run("claude", &failure("a", "make old"), &db, 1).unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE events SET summary = 'API_TOKEN=hunter2 make old'",
            [],
        )
        .unwrap();
    let id = evidence::load(&store).unwrap()[0].id.clone();
    evidence::decide(&store, &id, Outcome::Rejected, None, Some("no"), 2, 0).unwrap();
    let pattern = store.decision(&id).unwrap().unwrap().pattern.unwrap();
    assert_eq!(pattern, "API_TOKEN=[redacted] make old");
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[test]
fn a_new_store_and_its_wal_files_are_private() {
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("data/events.db");
    let _store = Store::open(&db).unwrap();
    for name in ["events.db", "events.db-wal", "events.db-shm"] {
        assert_eq!(mode(&tmp.path().join("data").join(name)), 0o600, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn opening_an_old_store_tightens_it_and_keeps_its_events() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("events.db");
    let writer = Store::open(&db).unwrap();
    run("claude", &failure("a", "make old"), &db, 1).unwrap();
    let files = ["events.db", "events.db-wal", "events.db-shm"].map(|name| tmp.path().join(name));
    for file in &files {
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    run("claude", &failure("b", "make new"), &db, 2).unwrap();
    for file in &files {
        assert_eq!(mode(file), 0o600, "{}", file.display());
    }
    assert_eq!(writer.session_history("claude", "s", 10).unwrap().len(), 2);
}

#[test]
fn a_password_goes_wherever_the_program_is_named() {
    for command in [
        "/usr/bin/mysql -uroot -pHunter2 app",
        "docker exec db /opt/mysql/bin/mysql -pHunter2",
        "sudo mysqldump -pHunter2 app",
        "(mysql -pHunter2 app)",
        r".\mysql.exe -u root -pHunter2",
        r".\mongosh.exe -u a -p Hunter2",
        r#"& "C:\Program Files\MySQL\bin\mysql.exe" -pHunter2"#,
        "x=$(mongosh -u a -p Hunter2)",
        "mysql \\\n-pHunter2 app",
        "mongosh -u a -p \\\n  Hunter2",
        "cd /tmp\nmysql -pHunter2 app",
    ] {
        let kept = redact(command);
        assert!(!kept.contains("Hunter2"), "{command}: {kept}");
        assert!(kept.contains("[redacted]"), "{command}: {kept}");
    }
}
