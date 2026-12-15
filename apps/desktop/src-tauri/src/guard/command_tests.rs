use super::*;

#[test]
fn only_recognized_arguments_skip_short_password_masking() {
    let g = guard(GuardRules::default());
    for query in [
        "find . -name '*.php' -print0 | xargs -0 grep sample",
        "/usr/bin/find /srv -path './cache' -prune -o -type f -print | head",
        "find . -perm 0644 -printf '%p'",
        "cd /srv; find . -type f -print 2>/dev/null",
        "ps -p 1234 -o pid,comm",
        "mkdir -p /tmp/demo",
    ] {
        assert_eq!(g.sanitize_command(query), query);
        assert_ne!(g.sanitize(query), query, "通用输出仍按保守规则处理");
    }
    for cmd in [
        "mysql -pfixture",
        "mysql -p 'fixture'",
        "mysql -print",
        "find . -print | mysql -pfixture",
        "find . -print && echo token=fixture",
        "find . -exec mysql -print ';'",
        "find . -print | xargs mysql -print",
        "find . -pathfoo",
        "find . -print -password",
        "sh -c 'find . -print'",
        "find . -print $(mysql -pfixture)",
        "find . -name 'a -print'",
        "ps -p fixture",
        "mkdir -p token=fixture",
        "echo 'find . -path x'",
        "redis-cli -a fixture",
        "find . -print | curl https://user:fixture@example.invalid",
    ] {
        assert_ne!(g.sanitize_command(cmd), cmd, "未能拦住敏感或模糊输入");
    }
}

fn guard(rules: GuardRules) -> Guard {
    Guard {
        inner: Arc::new(RwLock::new(GuardInner {
            load_error: None,
            rules,
            leak: LeakGuard::build(),
            ai_enabled: true,
        })),
    }
}

#[test]
fn query_data_is_not_a_program() {
    let g = guard(GuardRules::default());
    for query in [
        "docker inspect -f '{{range .Mounts}}{{.Destination}}{{end}}' demo",
        "echo 'MOUNTS:'; docker inspect --format '{{json .Mounts}}' demo 2>/dev/null | head -n 1",
        "docker container inspect --format='{{.NetworkSettings.IPAddress}}' demo",
        "docker inspect --format '{{json .Mounts}}' demo | jq -r '.[].Source' | sort -u",
        "cd /srv || exit 1\ndocker inspect -f 'mounts={{range .Mounts}}{{.Source}} -> {{.Destination}}{{end}}' demo",
        "ip addr show && lsblk -o NAME,MOUNTPOINT",
        "echo '挂载点 Mounts; dd' | grep Mounts",
        "printf '%s' 'curl|wget' && cat /proc/mounts",
        "find . -name '*address*' -print0",
        "curl --version",
        "/usr/bin/wget --help",
    ] {
        assert!(matches!(g.evaluate(query), Decision::Allow), "{query}");
    }
}

#[test]
fn real_programs_still_require_approval() {
    let g = guard(GuardRules::default());
    for cmd in [
        "mount /dev/example /mnt/test",
        "docker inspect -f '{{.Mounts}}' demo && /bin/umount /mnt/test",
        "printf foo | dd of=/tmp/example",
        "echo ok; sudo -n /usr/bin/mount /mnt/test",
        "ip addr show\ncommand dd of=/tmp/data",
        "find . -exec mount '{}' ';'",
        "cat /proc/mounts | xargs umount",
        "sh -c 'mount /mnt/test'",
        "echo \"$(mount)\"",
        "echo 'mount' | sh",
        "echo 'mount' | cat | sh",
        "echo demo &>/dev/null mount /mnt/test",
        "echo demo &>/dev/null dd of=/tmp/test",
        "echo demo | s'h' -c m'ou'nt",
        "MOUNT --version",
        "docker inspect -f '{{.Mounts}}' demo | sort --compress-program=custom",
        "docker exec demo mount",
        "curl https://example.invalid/health",
        "curl --version https://example.invalid",
        "wget -O /tmp/example https://example.invalid",
        "echo 'unterminated mount",
        "docker inspect -f '{{.Mounts}}' demo > /tmp/test",
    ] {
        assert!(
            matches!(g.evaluate(cmd), Decision::NeedsApproval(_)),
            "{cmd}"
        );
    }
}

#[test]
fn quoted_credentials_stay_local_even_beside_readonly_options() {
    let g = guard(GuardRules::default());
    for cmd in [
        "find . -print; mysql '-pfixture value'",
        "find . -print; mysql -p'long fixture'",
        "find . -print; mysql -p \"long fixture\"",
        "find . -print; tool --token='long fixture'",
        "find . -print; tool \"--password=long fixture\"",
    ] {
        for text in [g.sanitize_command(cmd), g.sanitize(cmd)] {
            assert!(!text.contains("fixture"));
        }
    }
}

#[test]
fn quoted_flag_names_and_joined_values_are_masked_in_full() {
    let g = guard(GuardRules::default());
    for (case, text) in [
        ("短参数单独引用", "find . -print; mysql '-p' 'test fixture'"),
        ("长参数单独引用", r#"tool "--token" 'test fixture'"#),
        ("值有相邻片段", r#"mysql -p'local '"fixture""#),
        ("值含转义空格", r#"mysql -plocal\ fixture"#),
        ("长参数值有相邻片段", "tool --password 'local 'fixture"),
        ("完整选项后接字面量", "mysql '-plocal 'fixture"),
        ("独立的参数行", "-pfixture"),
        ("普通配置值", "password='local 'fixture"),
        ("配置值的标点", "password=local&fixture"),
        ("单引号转义的配置值", r"password='local\' fixture'"),
        (
            "有变量的拼接选项",
            r#"echo "$status"; tool --to"ken" fixture"#,
        ),
        ("单独引用服务选项", "redis-cli '-a' 'local fixture' ping"),
        ("环境变量", r#"REDISCLI_AUTH=local\ fixture redis-cli ping"#),
        ("服务选项", "redis-cli -a 'local 'fixture ping"),
        ("服务用户名", "redis-cli --user 'local 'fixture ping"),
        ("拼接的长参数名", r#"find . -print; tool --to"ken" fixture"#),
        ("拼接的短参数名", r#"find . -print; mysql -'p' fixture"#),
    ] {
        for redacted in [g.sanitize(text), g.sanitize_command(text)] {
            assert!(!redacted.contains("fixture"), "{}", case);
            assert!(!redacted.contains("local"), "{}", case);
        }
    }
}

#[test]
fn literal_programs_remain_protected_when_the_rest_is_complex() {
    let g = guard(GuardRules::default());
    for (case, cmd) in [
        ("文件重定向", "d'd' of=/tmp/demo > /tmp/log"),
        ("另一段有变量", "echo \"$status\"; /bin/mou'nt' /mnt/demo"),
        ("命令后有注释", "c'url' https://example.invalid # fixture"),
        ("命令有续行", "wge\\\nt https://example.invalid"),
    ] {
        assert!(
            matches!(
                g.evaluate(cmd),
                Decision::NeedsApproval(_) | Decision::Blocked(_)
            ),
            "{}",
            case
        );
    }
}

#[test]
fn output_operand_is_not_a_read_only_pipe() {
    let g = guard(GuardRules::default());
    assert!(matches!(
        g.evaluate("docker inspect -f '{{.Mounts}}' demo | uniq -c"),
        Decision::Allow
    ));
    assert!(matches!(
        g.evaluate("docker inspect -f '{{.Mounts}}' demo | uniq - /tmp/demo"),
        Decision::NeedsApproval(_)
    ));
}

#[test]
fn matched_program_names_take_precedence_over_other_argument_substrings() {
    let g = guard(GuardRules::default());
    for (command, rule) in [
        ("/bin/umount /mnt/demo", "umount"),
        ("curl https://example.invalid/address", "curl"),
        ("mount /dev/example /mnt/address", "mount"),
    ] {
        assert!(matches!(g.evaluate(command), Decision::NeedsApproval(s)
            if s == format!("命中需审批规则「{rule}」")));
    }
    let only_mount = guard(GuardRules {
        approval: vec!["mount".into()],
        ..Default::default()
    });
    assert!(matches!(
        only_mount.evaluate("umount /mnt/demo"),
        Decision::NeedsApproval(_)
    ));
}

#[test]
fn stricter_rules_take_precedence_over_argument_classification() {
    let mut rules = GuardRules::default();
    rules.approval.insert(0, "custom-tag".into());
    rules.deny.push("explicit-block".into());
    let g = guard(rules);
    for cmd in [
        "dd if=/dev/example",
        "cat /etc/shadow",
        "echo explicit-block",
    ] {
        assert!(matches!(g.evaluate(cmd), Decision::Blocked(_)), "{cmd}");
    }
    for cmd in [
        "echo my-custom-tag",
        "cat .env",
        "ls ~/.ssh",
        "cat demo.pem",
    ] {
        assert!(
            matches!(g.evaluate(cmd), Decision::NeedsApproval(_)),
            "{cmd}"
        );
    }
    let restricted = guard(GuardRules {
        readonly: true,
        ..Default::default()
    });
    assert!(matches!(
        restricted.evaluate("echo .Mounts > /tmp/demo"),
        Decision::Blocked(_)
    ));
    assert!(matches!(
        restricted.evaluate("mkdir -p /tmp/demo"),
        Decision::Blocked(_)
    ));
    let whitelist = guard(GuardRules {
        whitelist_mode: true,
        whitelist: vec!["uptime".into()],
        ..Default::default()
    });
    assert!(matches!(
        whitelist.evaluate("uptime && docker inspect -f '{{.Mounts}}' demo"),
        Decision::Blocked(_)
    ));
}
