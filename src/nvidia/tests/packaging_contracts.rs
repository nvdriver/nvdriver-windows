//! Host-side packaging contract tests: verify the MSI custom action hands
//! `install_driver.ps1` a well-formed command line (issue #93).

const WXS: &str = include_str!("../../../packaging/msi/nvdriver_wddm.wxs");

/// Extract a `CustomAction` element's `Value` attribute and XML-unescape the
/// entities WiX uses (`&quot;` and `&amp;`).
fn custom_action_value(wxs: &str, id: &str) -> String {
    let start = wxs
        .find(&format!("<CustomAction Id=\"{id}\""))
        .expect("custom action must exist");
    let rest = &wxs[start..];
    let end = rest.find("/>").expect("custom action must be self-closing");
    let elem = &rest[..end];
    let marker = "Value=\"";
    let vstart = elem.find(marker).expect("custom action must have a Value") + marker.len();
    let vrest = &elem[vstart..];
    let vend = vrest.find('"').expect("Value attribute must be terminated");
    vrest[..vend].replace("&quot;", "\"").replace("&amp;", "&")
}

/// Parse one argument from a Windows command line using the `CommandLineToArgvW`
/// / MSVC CRT quoting rules: backslashes are literal unless followed by a
/// double quote; an odd backslash run before `"` escapes the quote.
fn parse_windows_arg(cmd: &str) -> (String, &str) {
    let s = cmd.trim_start();
    let mut out = String::new();
    let mut backslashes = 0usize;
    let mut in_quotes = false;
    for (idx, ch) in s.char_indices() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes / 2));
                if backslashes % 2 == 1 {
                    out.push('"');
                } else {
                    in_quotes = !in_quotes;
                }
                backslashes = 0;
            }
            c if c.is_whitespace() && !in_quotes => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                return (out, &s[idx + c.len_utf8()..]);
            }
            c => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                out.push(c);
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes));
    (out, "")
}

fn arg_after<'a>(cmd: &'a str, flag: &str) -> (String, &'a str) {
    let pos = cmd.find(flag).expect("flag must be present");
    parse_windows_arg(&cmd[pos + flag.len()..])
}

#[test]
fn install_action_package_dir_survives_trailing_backslash() {
    let value = custom_action_value(WXS, "SetInstallDriverCmd");
    let (package_dir, rest) = arg_after(&value, "-PackageDir ");
    assert_eq!(package_dir, "[INSTALLFOLDER].");
    let (skip_flag, _) = parse_windows_arg(rest);
    assert_eq!(
        skip_flag, "-SkipTestSigningCheck",
        "-SkipTestSigningCheck must remain a separate argument, not be swallowed by -PackageDir"
    );

    // Simulate MSI expanding [INSTALLFOLDER] to a directory that ends in `\`.
    let expanded = value.replace("[INSTALLFOLDER]", r"C:\Program Files\nvdriver-windows\");
    let (package_dir, rest) = arg_after(&expanded, "-PackageDir ");
    assert_eq!(package_dir, r"C:\Program Files\nvdriver-windows\.");
    let (skip_flag, _) = parse_windows_arg(rest);
    assert_eq!(skip_flag, "-SkipTestSigningCheck");
}

#[test]
fn parser_detects_legacy_bare_trailing_backslash_bug() {
    // The pre-fix command line: the `\"` escapes the closing quote, so the
    // trailing flag gets swallowed into PackageDir and Test-Path throws
    // ItemExistsArgumentError.
    let broken = r#""powershell.exe" -File "C:\pkg\install_driver.ps1" -PackageDir "C:\pkg\" -SkipTestSigningCheck"#;
    let (package_dir, rest) = arg_after(broken, "-PackageDir ");
    assert_eq!(package_dir, r#"C:\pkg" -SkipTestSigningCheck"#);
    assert!(rest.trim().is_empty());
}
