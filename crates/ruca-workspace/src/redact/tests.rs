use super::*;

/// None of `secrets` is left of `text`, also not in part, and `kept` is.
fn hides(text: &str, secrets: &[&str], kept: &[&str]) {
    let shown = shown(text);
    for secret in secrets {
        assert!(!shown.contains(secret), "{secret:?} of {text:?}: {shown:?}");
    }
    for kept in kept {
        assert!(shown.contains(kept), "{kept:?} of {text:?}: {shown:?}");
    }
}

#[test]
fn an_address_loses_its_user_and_password_however_they_are_written() {
    let all = ["alice", "hunt", "er2"];
    for (text, kept) in [
        (
            "fatal: unable to access 'https://alice:hunter2@git.example/o/r.git/': gone",
            "'https://git.example/o/r.git/': gone",
        ),
        (
            "https://alice@git.example/r and more",
            "https://git.example/r and more",
        ),
        (
            "HTTPS://ALICE:hunter2@git.example/r",
            "HTTPS://git.example/r",
        ),
        (
            "ssh://alice:hunter2@git.example:22/r",
            "ssh://git.example:22/r",
        ),
        // Percent-encoded, in part, as a whole, and in another address.
        (
            "https://alice:hunt%40er2%2F@git.example/r",
            "https://git.example/r",
        ),
        (
            "https://alice%3Ahunter2%40git.example/r",
            "https://git.example/r",
        ),
        (
            "https://sso.example/?to=https%3A%2F%2Falice%3Ahunter2%40git.example%2Fr&x=1",
            "https%3A%2F%2Fgit.example%2Fr&x=1",
        ),
        // What had to be encoded and was not.
        (
            "https://alice:hunt@er2@git.example/r",
            "https://git.example/r",
        ),
        (
            "https://alice:hunt/er2@git.example/r",
            "https://git.example/r",
        ),
        (
            "https://alice:hunt?er2#@git.example/r",
            "https://git.example/r",
        ),
        ("https://hunt/er2@git.example/r", "https://git.example/r"),
        // Broken over lines, by a hook and by a server.
        (
            "to https://alice:hunt\ner2@git.example/r",
            "to https://git.example/r",
        ),
        (
            "to https://alice\n   :hunt\n   er2@git.example/r",
            "to https://git.example/r",
        ),
        (
            "remote: to https://alice:hunt\r\nremote: er2@git.example/r",
            "remote: to https://git.example/r",
        ),
        (
            "to https://alice:hu/nt\ner2@git.example/r",
            "to https://git.example/r",
        ),
        // Hidden characters and colours between.
        (
            "https://ali\u{200b}ce:hunt\x1b[1mer2@git.example/r",
            "https://git.example/r",
        ),
        (
            "alice@git.example: Permission denied (publickey).",
            "git.example: Permission denied",
        ),
        ("To alice:hunter2@[::1]:o/r.git", "To [::1]:o/r.git"),
        (
            "alice@192.0.2.1: Permission denied",
            "192.0.2.1: Permission denied",
        ),
        (
            "a,https://alice:hunter2@one.example/,https://alice:hunter2@two.example/",
            "a,https://one.example/,https://two.example/",
        ),
    ] {
        hides(text, &all, &[kept]);
    }
}

#[test]
fn headers_answers_and_helpers_lose_their_secrets() {
    for (text, secrets, kept) in [
        (
            "> Authorization: Basic aHVudA==\n> Accept: x",
            &["aHVudA"][..],
            "> Accept: x",
        ),
        (
            "Authorization: Bearer abc.def ghi",
            &["abc", "def", "ghi"],
            "Authorization: ",
        ),
        (
            "proxy-authorization:Negotiate YIIabc",
            &["YIIabc"],
            "proxy-authorization:",
        ),
        (
            "Authorization: Basic\n  aHVu\n  dA==\nnext line",
            &["aHVu", "dA=="],
            "\nnext line",
        ),
        (
            "remote: Authorization:\nremote:   Basic aHVu\nremote: dA==",
            &["aHVu", "dA=="],
            "remote: Auth",
        ),
        (
            "Authorization%3A%20Basic%20aHVudA%3D%3D",
            &["aHVudA"],
            "Authorization%3A",
        ),
        (
            r#"{"Authorization":"Bearer abc","n":1}"#,
            &["abc"],
            r#""n":1}"#,
        ),
        (
            "http.extraheader=AUTHORIZATION: basic aHVudA==",
            &["aHVudA"],
            "http.extraheader=",
        ),
        (
            "Set-Cookie: session=hunter2; path=/",
            &["hunter2"],
            "Set-Cookie: ",
        ),
        // An askpass that shows what it was asked and answers.
        (
            "Username for 'https://git.example': alice\n",
            &["alice"],
            "Username for 'https://git.example': ",
        ),
        (
            "Password for 'https://alice@git.example': my pass",
            &["alice", "my", "pass"],
            "Password for 'https://git.example': ",
        ),
        // What a credential helper prints.
        (
            "protocol=https\nhost=git.example\nusername=alice\npassword=my secret pass\npassword_expiry_utc=1\noauth_refresh_token=xyz\n",
            &["alice", "my", "secret", "xyz"],
            "host=git.example\n",
        ),
        ("+ TOKEN=hunter2 deploy", &["hunter2"], "TOKEN="),
        // What `GIT_CURL_VERBOSE` adds. A token can be the user.
        (
            "* Server auth using Basic with user 'hunter2'\n> GET /",
            &["hunter2"],
            "with user [removed]\n> GET /",
        ),
        (
            "http.c:845: == Info: [HTTP/2] [1] [authorization: Basic aHVudA==]\nhttp.c:2",
            &["aHVudA"],
            "\nhttp.c:2",
        ),
        (
            "+ curl -u alice:hunter2 https://git.example",
            &["alice", "hunter2"],
            "+ curl [removed] https://git.example",
        ),
        (
            "run --password hunter2 now",
            &["hunter2"],
            "run --password [removed] now",
        ),
        (
            "machine x login alice password hunter2\n",
            &["hunter2"],
            "password ",
        ),
        (
            r#"it said "client_secret" : "hunter 2", "n""#,
            &["hunter", "2"],
            r#", "n""#,
        ),
        (
            r#"{\"api_key\":\"hunter2\",\"n\":1}"#,
            &["hunter2"],
            r#"\"n\":1}"#,
        ),
        (
            "see https://git.example/?private_token=hunter2&x=1",
            &["hunter2"],
            "?private_token=",
        ),
        (
            "the DEPLOY_KEY_PASS=hunter2 was used",
            &["hunter2"],
            "was used",
        ),
        (
            "{\"secret\": \"hunt\ner2\", \"n\": 1}",
            &["hunt", "er2"],
            ", \"n\": 1}",
        ),
        (
            "MAILER_KEY: hunter2\nlast line",
            &["hunter2"],
            "MAILER_KEY: [removed]\nlast line",
        ),
        ("password: my pass phrase", &["my", "phrase"], "password: "),
        (
            "password:\n  hunter2\nlast line",
            &["hunter2"],
            "\nlast line",
        ),
    ] {
        hides(text, secrets, &[kept]);
    }
}

#[test]
fn a_token_is_known_by_its_form_also_when_it_is_broken() {
    // Put together here, so that no scanner takes this file for a leak.
    let long = "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8";
    for start in [
        "ghp_",
        "gho_",
        "ghs_",
        "ghs_12345_eyJhbGciOiJ.",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "sk-ant-",
        "npm_",
        "hf_",
        "AIza",
        "ya29.",
        "sk_live_",
        "ATATT",
        "eyJhbGciOiJ.",
    ] {
        hides(
            &format!("used {start}{long}, sorry"),
            &[long, "B2c3"],
            &["used [removed], sorry"],
        );
    }
    hides(
        &format!("used AKIA{}", "ABCDEFGHIJKLMNOP"),
        &["ABCD"],
        &["used "],
    );
    let (first, last) = long.split_at(12);
    for text in [
        format!("used ghp_{first}\n{last}\nand then"),
        format!("remote: used ghp_{first}\nremote:   {last}  \nremote: and then"),
        format!("used ghp_{first}\n{last} and then"),
        format!("used ghp_\n{first}\n{last}\nand then"),
        format!("used ghp_{first}\u{200d}\x1b[1m{last}\nand then"),
    ] {
        hides(&text, &[first, last], &["used [removed]", "and then"]);
    }
    let key = |of: &str| {
        format!(
            "x\n-----BEGIN {of}PRIVATE KEY-----\n{first}\n{last}\n-----END {of}PRIVATE KEY-----\ny"
        )
    };
    for of in ["", "OPENSSH ", "EC "] {
        hides(&key(of), &[first, last], &["x\n[removed]\ny"]);
    }
    let two = key("") + &key("RSA ");
    hides(&two, &[first, last], &["x\n[removed]\nyx\n[removed]\ny"]);
    // The beginning or the end is not there.
    hides(
        two.split_once("KEY-----").unwrap().1,
        &[first, last],
        &["\nyx\n", "\ny"],
    );
    hides(
        key("").rsplit_once("-----END").unwrap().0,
        &[first, last],
        &["x\n"],
    );
}

#[test]
fn what_is_no_secret_stays() {
    for text in [
        "To https://git.example/o/r.git\n ! [rejected]        HEAD -> main (fetch first)",
        "fatal: could not read Password for 'https://git.example': terminal prompts disabled",
        "npm warn deprecated inflight@1.0.6: This module is not supported",
        "GET https://registry.example/@scope%2fpkg - 404\nhttps://registry.example/@scope/pkg",
        "http://localhost:4873/@scope/pkg and https://unpkg.example/react@18/index.js",
        "src/token.rs:12:5: error: cannot find Token::new in password.ts:3",
        "remote: GitLab: The authorization has expired",
        "See https://docs.example/a\nand mail to team@example.org",
        "remote: Support for password authentication was removed on August 13, 2021.",
        "Cache restored from key: Linux-x64-abc, cache_key=abc",
        "a task-management-with-a-long-name and risk-something-very-long-too",
    ] {
        assert_eq!(shown(text), text);
    }
}

#[test]
fn hidden_and_reordering_characters_are_taken_out_of_every_line() {
    let text = "\u{feff}a\u{202e}b\u{2066}c\x1b]0;title\x07\x1b[31md\x00\x08e   \r\nf\rg\t\n\n";
    assert_eq!(shown(text), "abcde\nf\ng");
    let joined = "\u{1f469}\u{200d}\u{1f4bb} \u{645}\u{6cc}\u{200c}\u{62e}";
    assert_eq!(shown(joined), joined);
}

#[test]
fn much_text_that_looks_like_the_start_of_an_address_is_read_in_time() {
    let started = std::time::Instant::now();
    for text in [
        "a://",
        "https://a\n",
        "a@b:",
        "password=\n",
        "token=\"",
        "token=",
        "cookie:",
        "Basic ",
        " -u a:b",
        "-----END PRIVATE KEY-----",
    ] {
        shown(&text.repeat(64 * 1024 / text.len()));
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
}
