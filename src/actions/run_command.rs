use anyhow::{Result, bail, ensure};
use std::{
    os::windows::process::CommandExt,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

static NEXT_COMMAND_ID: AtomicU64 = AtomicU64::new(0);

pub(super) fn prepare_for_action(
    template: &str,
    selection: Option<&str>,
    clipboard: Option<&str>,
    hidden: bool,
) -> Result<Command> {
    for value in [selection, clipboard].into_iter().flatten() {
        super::selection::validate_cmd_data(value)?;
    }
    let mut child = Command::new("cmd.exe");
    let prefix = format!(
        "MOUSEINC_X_{}_{}",
        std::process::id(),
        NEXT_COMMAND_ID.fetch_add(1, Ordering::Relaxed)
    );
    let mut variable_index = 0;
    let mut bindings = Vec::new();
    let mut uses_dynamic_data = false;
    let mut bind = |value: &str| {
        let name = format!("{prefix}_{variable_index}");
        variable_index += 1;
        bindings.push((name.clone(), format!("_{value}")));
        format!("!{name}:~1!")
    };
    let mut expanded = String::with_capacity(template.len());
    let mut remaining = template;
    while !remaining.is_empty() {
        let value = if remaining.starts_with("%selection%") {
            selection.map(|value| ("%selection%".len(), value.to_owned()))
        } else if remaining.starts_with("%clipboard%") {
            clipboard.map(|value| ("%clipboard%".len(), value.to_owned()))
        } else if let Some(after_percent) = remaining.strip_prefix('%') {
            after_percent.find('%').and_then(|end| {
                let name = &after_percent[..end];
                if name.is_empty()
                    || !name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                {
                    return None;
                }
                std::env::vars_os()
                    .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case(name))
                    .map(|(_, value)| (end + 2, value.to_string_lossy().into_owned()))
            })
        } else {
            None
        };
        if let Some((length, value)) = value {
            super::selection::validate_cmd_data(&value)?;
            uses_dynamic_data = true;
            ensure!(
                !expanded.ends_with('^'),
                "RunCommand 占位符前的 caret 转义无法安全解析"
            );
            if value.is_empty() {
                make_empty_echo_operand_safe(&mut expanded);
            }
            let empty_echo = value.is_empty() && expanded.ends_with("echo(");
            expanded.push_str(&bind(&value));
            let suffix = &remaining[length..];
            remaining = if empty_echo {
                trim_empty_echo_redirection_spacing(suffix)
            } else {
                suffix
            };
            continue;
        }
        let character = remaining.chars().next().unwrap();
        if character == '!' {
            expanded.push_str(&bind("!"));
        } else {
            expanded.push(character);
        }
        remaining = &remaining[character.len_utf8()..];
    }

    let command = if uses_dynamic_data {
        let requires_pipeline_protection = bindings.iter().any(|(_, value)| {
            value[1..].chars().any(|character| {
                matches!(
                    character,
                    '&' | '|' | '<' | '>' | '^' | '%' | '!' | '"' | '(' | ')'
                )
            })
        });
        if requires_pipeline_protection {
            child.envs(bindings);
            protect_data_pipelines(&expanded, &prefix)?
        } else {
            for (name, value) in bindings {
                expanded = expanded.replace(&format!("!{name}:~1!"), &value[1..]);
            }
            expanded
        }
    } else {
        template.to_owned()
    };
    child.args(["/D", "/S"]);
    if uses_dynamic_data {
        child.arg("/V:ON");
    }
    child.arg("/C").raw_arg(format!("\"{command}\""));
    if hidden {
        child.creation_flags(CREATE_NO_WINDOW.0);
    }
    Ok(child)
}

fn protect_data_pipelines(command: &str, prefix: &str) -> Result<String> {
    let mut operators = Vec::new();
    let bytes = command.as_bytes();
    let mut quoted = false;
    let mut has_group = false;
    let mut segment_start = 0;
    let mut redirection_end = None;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'^' if !quoted => index = (index + 2).min(bytes.len()),
            b'"' => {
                quoted = !quoted;
                index += 1;
            }
            b'(' if !quoted => {
                has_group |= !is_echo_command(&command[segment_start..index]);
                index += 1;
            }
            b')' if !quoted => {
                has_group |= !is_echo_command(&command[segment_start..index]);
                index += 1;
            }
            b'<' | b'>' if !quoted => {
                redirection_end = Some(index + 1);
                index += 1;
            }
            b'&' if !quoted && redirection_end == Some(index) => index += 1,
            b'&' | b'|' if !quoted => {
                let operator = bytes[index];
                let is_logical_pair = bytes.get(index + 1) == Some(&operator);
                let end = index + usize::from(is_logical_pair) + 1;
                operators.push((index, end, operator == b'|' && !is_logical_pair));
                index = end;
                segment_start = end;
            }
            _ => index += 1,
        }
    }
    let has_pipeline = operators.iter().any(|operator| operator.2);
    if has_group && has_pipeline {
        bail!("RunCommand 带分组的管道无法安全传递此占位数据");
    }

    let mut output = String::with_capacity(command.len());
    let mut start = 0;
    for (operator_index, (operator_start, operator_end, is_pipe)) in operators.iter().enumerate() {
        let segment = &command[start..*operator_start];
        let has_adjacent_pipe = *is_pipe || operator_index > 0 && operators[operator_index - 1].2;
        if has_adjacent_pipe && segment.contains(prefix) {
            output.push_str(&format!(
                "cmd.exe /D /V:ON /S /C \"{}\"",
                segment.replace('!', "^^!")
            ));
        } else {
            output.push_str(segment);
        }
        output.push_str(&command[*operator_start..*operator_end]);
        start = *operator_end;
    }
    let segment = &command[start..];
    if operators.last().is_some_and(|operator| operator.2) && segment.contains(prefix) {
        output.push_str(&format!(
            "cmd.exe /D /V:ON /S /C \"{}\"",
            segment.replace('!', "^^!")
        ));
    } else {
        output.push_str(segment);
    }
    Ok(output)
}

fn is_echo_command(command: &str) -> bool {
    let command = command.trim_start().trim_start_matches('@');
    command
        .get(..4)
        .is_some_and(|name| name.eq_ignore_ascii_case("echo"))
        && command
            .as_bytes()
            .get(4)
            .is_none_or(|next| !next.is_ascii_alphanumeric() && *next != b'_')
}

fn make_empty_echo_operand_safe(command: &mut String) {
    let mut start = 0;
    let mut quoted = false;
    let mut chars = command.char_indices().peekable();
    while let Some((index, character)) = chars.next() {
        match character {
            '^' if !quoted => {
                chars.next();
            }
            '"' => quoted = !quoted,
            '&' | '|' if !quoted => {
                start = index + character.len_utf8();
                if chars.peek().is_some_and(|(_, next)| *next == character) {
                    start += character.len_utf8();
                    chars.next();
                }
            }
            _ => {}
        }
    }
    let segment = &command[start..];
    let leading = segment.len() - segment.trim_start().len();
    let command_start = start + leading;
    let segment = &command[command_start..];
    let Some(command_name) = segment.get(..4) else {
        return;
    };
    if !command_name.eq_ignore_ascii_case("echo") {
        return;
    }
    let Some(separator) = segment.get(4..) else {
        return;
    };
    if separator.is_empty() || !separator.bytes().all(|byte| byte.is_ascii_whitespace()) {
        return;
    }
    let remaining_whitespace = separator[1..].to_owned();
    command.truncate(command_start);
    command.push_str("echo(");
    command.push_str(&remaining_whitespace);
}

fn trim_empty_echo_redirection_spacing(suffix: &str) -> &str {
    let trimmed = suffix.trim_start_matches(char::is_whitespace);
    if trimmed.starts_with(['<', '>']) {
        trimmed
    } else {
        suffix
    }
}

#[cfg(test)]
mod production_regressions;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn output(template: &str, selection: Option<&str>, clipboard: Option<&str>) -> Result<String> {
        let result = prepare_for_action(template, selection, clipboard, true)?.output()?;
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(String::from_utf8(result.stdout)?)
    }

    #[test]
    fn preserves_template_literals_and_native_redirection_spacing() -> Result<()> {
        let template = "echo \"a > b\" && echo \"a && b\" && echo \"echo literal\"";
        let mut native = Command::new("cmd.exe");
        let result = native
            .args(["/D", "/S", "/C"])
            .raw_arg(format!("\"{template}\""))
            .output()?;
        assert_eq!(output(template, None, None)?.as_bytes(), result.stdout);
        Ok(())
    }

    #[test]
    fn dynamic_templates_preserve_native_redirection_and_operator_spacing() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let target = directory.path().join("output.txt");
        let value = "value with spaces";
        let template = format!(
            "echo begin > \"{}\" && echo %clipboard% >> \"{}\" && echo end >> \"{}\"",
            target.display(),
            target.display(),
            target.display()
        );
        let native_template = template.replace("%clipboard%", value);
        let native = Command::new("cmd.exe")
            .args(["/D", "/V:OFF", "/S", "/C"])
            .raw_arg(format!("\"{native_template}\""))
            .output()?;
        assert!(native.status.success());
        let expected = fs::read(&target)?;
        let actual = prepare_for_action(&template, None, Some(value), true)?.output()?;
        assert!(actual.status.success());
        assert_eq!(fs::read(&target)?, expected, "value {value:?}");
        let template = format!(
            "echo begin > \"{}\" && echo %clipboard% >> \"{}\" && echo end >> \"{}\"",
            target.display(),
            target.display(),
            target.display()
        );
        let output = prepare_for_action(&template, None, Some(""), true)?.output()?;
        assert!(output.status.success());
        assert_eq!(fs::read_to_string(&target)?, "begin  \r\n \r\nend \r\n");
        Ok(())
    }

    #[test]
    fn clipboard_and_selection_metacharacters_stay_literal_in_both_quote_contexts() -> Result<()> {
        let value = "literal &|<>^%PATH%!VALUE! \" quotes";
        for token in ["%clipboard%", "%selection%"] {
            assert_eq!(
                output(&format!("echo {token}"), Some(value), Some(value))?,
                format!("{value}\r\n")
            );
            assert_eq!(
                output(&format!("echo \"{token}\""), Some(value), Some(value))?,
                format!("\"{value}\"\r\n")
            );
        }
        Ok(())
    }

    #[test]
    fn empty_values_use_an_empty_environment_expansion() -> Result<()> {
        for token in ["%clipboard%", "%selection%"] {
            assert_eq!(
                output(&format!("echo({token}"), Some(""), Some(""))?,
                "\r\n"
            );
        }
        Ok(())
    }

    #[test]
    fn data_does_not_run_commands_inside_a_pipeline() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let marker = directory.path().join("injected.txt");
        let value = format!(
            "literal & echo injected > \"{}\" & tail ^|<%PATH%!X!",
            marker.display()
        );
        for token in ["%clipboard%", "%selection%"] {
            let result = output(
                &format!("echo {token} | findstr /L literal"),
                Some(&value),
                Some(&value),
            )?;
            assert_eq!(result, format!("{value} \r\n"));
            assert!(!marker.exists());
        }
        Ok(())
    }

    #[test]
    fn unicode_is_allowed_but_control_characters_return_an_explicit_error() {
        for value in ["中文", "🐈", "C:\\用户\\MouseInc"] {
            for token in ["%clipboard%", "%selection%"] {
                prepare_for_action(&format!("echo {token}"), Some(value), Some(value), true)
                    .expect("Unicode dynamic data should be accepted");
            }
        }
        for value in ["line\r\nnext", "tab\tend", "null\0end"] {
            let error = prepare_for_action("echo %clipboard%", None, Some(value), true)
                .expect_err("control characters must be rejected");
            assert!(error.to_string().contains("控制字符"));
        }
    }

    #[test]
    fn explicit_shell_operators_finish_with_the_native_template_output() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let target = directory.path().join("out.txt");
        let template = format!(
            "echo begin > \"{}\" && echo %clipboard% >> \"{}\" && echo end >> \"{}\"",
            target.display(),
            target.display(),
            target.display()
        );
        let value = "literal &^%PATH%!VARIABLE!";
        let _ = prepare_for_action(&template, None, Some(value), true)?.output()?;
        assert_eq!(
            fs::read_to_string(target)?,
            format!("begin  \r\n{value}  \r\nend \r\n")
        );
        Ok(())
    }

    #[test]
    fn explicit_shell_operators_keep_quoted_metacharacters_literal() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let target = directory.path().join("out.txt");
        let marker = directory.path().join("marker.txt");
        let template = format!(
            "echo begin > \"{}\" && echo %clipboard% >> \"{}\" && echo end >> \"{}\"",
            target.display(),
            target.display(),
            target.display()
        );
        let value = format!("literal & echo injected > \"{}\" & tail", marker.display());
        let output = prepare_for_action(&template, None, Some(&value), true)?.output()?;
        assert!(output.status.success());
        assert!(!marker.exists());
        assert_eq!(
            fs::read_to_string(target)?,
            format!("begin  \r\n{value}  \r\nend \r\n")
        );
        Ok(())
    }

    #[test]
    fn pipe_data_stays_literal_when_the_template_uses_redirection() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let target = directory.path().join("out.txt");
        let marker = directory.path().join("marker.txt");
        let value = format!("literal | echo injected > \"{}\"", marker.display());
        let template = format!("echo %clipboard% > \"{}\"", target.display());
        let output = prepare_for_action(&template, None, Some(&value), true)?.output()?;
        assert!(output.status.success());
        assert!(!marker.exists());
        assert_eq!(fs::read_to_string(target)?, format!("{value} \r\n"));
        Ok(())
    }
}
