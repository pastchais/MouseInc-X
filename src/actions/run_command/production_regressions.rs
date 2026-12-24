use super::prepare_for_action;
use anyhow::Result;
use std::{fs, os::windows::process::CommandExt, process::Command};

fn native_output(template: &str) -> Result<std::process::Output> {
    Ok(Command::new("cmd.exe")
        .args(["/D", "/V:OFF", "/S", "/C"])
        .raw_arg(format!("\"{template}\""))
        .output()?)
}

fn assert_matches_native(template: &str, value: &str) -> Result<()> {
    let expected = native_output(&template.replace("%clipboard%", value))?;
    let actual = prepare_for_action(template, None, Some(value), true)?.output()?;
    assert_eq!(actual.status.code(), expected.status.code(), "{template}");
    assert_eq!(actual.stdout, expected.stdout, "{template}");
    assert_eq!(actual.stderr, expected.stderr, "{template}");
    Ok(())
}

fn assert_file_matches_native(template_prefix: &str) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let target = directory.path().join("output.txt");
    let template = format!("{template_prefix} > \"{}\"", target.display());
    let expected = native_output(&template.replace("%clipboard%", "x"))?;
    assert!(expected.status.success());
    let expected_bytes = fs::read(&target)?;
    fs::remove_file(&target)?;
    let actual = prepare_for_action(&template, None, Some("x"), true)?.output()?;
    assert_eq!(actual.status.code(), expected.status.code(), "{template}");
    assert_eq!(actual.stdout, expected.stdout, "{template}");
    assert_eq!(fs::read(&target)?, expected_bytes, "{template}");
    Ok(())
}

#[test]
fn and_chain_keeps_pipeline_precedence() -> Result<()> {
    assert_matches_native("echo %clipboard% && echo tail | findstr /L tail", "head")
}

#[test]
fn or_chain_keeps_pipeline_precedence_and_exit_status() -> Result<()> {
    assert_matches_native(
        "echo %clipboard% || echo fallback | findstr /L fallback",
        "head",
    )
}

#[test]
fn escaped_redirection_is_literal_text() -> Result<()> {
    assert_matches_native("echo ^> %clipboard%", "x")
}

#[test]
fn escaped_pipe_preserves_echo_text_and_file_bytes() -> Result<()> {
    assert_file_matches_native("echo start ^| echo %clipboard%")
}

#[test]
fn escaped_ampersand_preserves_echo_text_and_file_bytes() -> Result<()> {
    assert_file_matches_native("echo ^& echo %clipboard%")
}

#[test]
fn literal_bangs_do_not_enable_dynamic_template_processing() -> Result<()> {
    for template in [
        "echo Hello! && echo World",
        "echo Hello! | findstr /L Hello",
    ] {
        assert_matches_native(template, "unused")?;
    }
    Ok(())
}

#[test]
fn operators_keep_native_whitespace_without_redirection() -> Result<()> {
    for template in [
        "echo a && echo %clipboard% && echo b",
        "echo \"%clipboard%\" | findstr /L \"x\"",
    ] {
        assert_matches_native(template, "x")?;
    }
    Ok(())
}

#[test]
fn mixed_pipeline_keeps_dynamic_data_literal_without_injection() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let marker = directory.path().join("injected.txt");
    let value = format!(
        "literal & echo injected > \"{}\" & tail ^|<%PATH%!X!",
        marker.display()
    );
    for token in ["%clipboard%", "%selection%"] {
        let template = format!("echo {token} && echo tail | findstr /L tail");
        let actual = prepare_for_action(&template, Some(&value), Some(&value), true)?.output()?;
        assert!(!marker.exists(), "{token} executed shell data");
        assert!(actual.status.success(), "{token}: {actual:?}");
        assert_eq!(actual.stdout, format!("{value} \r\ntail \r\n").as_bytes());
    }
    Ok(())
}

#[test]
fn quoted_pipeline_data_preserves_every_character_without_injection() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let marker = directory.path().join("injected.txt");
    let special = "literal &|<>^%PATH%!VALUE! \" quotes";
    let attack = format!(
        "{special} & echo injected > \"{}\" & tail",
        marker.display()
    );
    for token in ["%clipboard%", "%selection%"] {
        for value in [special, attack.as_str()] {
            let template = format!("echo \"{token}\" | findstr /L literal");
            let actual = prepare_for_action(&template, Some(value), Some(value), true)?.output()?;
            assert!(!marker.exists(), "{token} executed shell data");
            assert!(actual.status.success(), "{token}: {actual:?}");
            assert_eq!(actual.stdout, format!("\"{value}\" \r\n").as_bytes());
        }
    }
    Ok(())
}

#[test]
fn right_pipeline_leaf_preserves_dynamic_search_data() -> Result<()> {
    assert_matches_native("echo head | findstr /L \"%clipboard%\"", "head")
}

#[test]
fn grouped_left_pipeline_leaf_preserves_native_output() -> Result<()> {
    assert_matches_native("(echo %clipboard% && echo tail) | findstr /L head", "head")
}

#[test]
fn grouped_inner_pipeline_preserves_native_output() -> Result<()> {
    assert_matches_native("(echo %clipboard% | findstr /L head) && echo tail", "head")
}

#[test]
fn unpaired_echo_parenthesis_does_not_hide_a_pipeline() -> Result<()> {
    assert_matches_native("echo(%clipboard% | findstr /L head", "head")
}

#[test]
fn pipeline_handle_redirection_preserves_both_dynamic_leaves() -> Result<()> {
    for template in [
        "echo %clipboard% 2>&1 | findstr /L head",
        "echo head | findstr /L \"%clipboard%\" 2>&1",
    ] {
        assert_matches_native(template, "head")?;
    }
    Ok(())
}

#[test]
fn escaped_literal_bangs_do_not_enable_dynamic_processing() -> Result<()> {
    for template in ["echo ^!", "echo ^! | findstr /L !"] {
        assert_matches_native(template, "unused")?;
    }
    Ok(())
}

#[test]
fn grouped_pipelines_reject_data_that_cannot_be_safely_reparsed() {
    let value = "literal & echo unexpected 1>&2 & rem";
    for template in [
        "(echo %clipboard% && echo tail) | findstr /L literal",
        "(echo %clipboard% | findstr /L literal) | findstr /L literal",
    ] {
        let error = prepare_for_action(template, None, Some(value), true).unwrap_err();
        assert!(
            error.to_string().contains("带分组的管道无法安全传递"),
            "{error:#}"
        );
    }
}

#[test]
fn echo_parentheses_do_not_expose_pipeline_data_to_a_second_parse() -> Result<()> {
    let value = "literal & echo unexpected 1>&2 & rem";
    for (template, expected_prefix) in [
        ("echo(%clipboard% | findstr /L literal", ""),
        ("@echo(%clipboard% | findstr /L literal", ""),
        ("echo (%clipboard% | findstr /L literal", "("),
        (
            "echo left(right %clipboard% | findstr /L literal",
            "left(right ",
        ),
    ] {
        let actual = prepare_for_action(template, None, Some(value), true)?.output()?;
        assert!(actual.status.success(), "{template}: {actual:?}");
        assert!(actual.stderr.is_empty(), "{template}: {actual:?}");
        assert_eq!(
            actual.stdout,
            format!("{expected_prefix}{value} \r\n").as_bytes(),
            "{template}"
        );
    }
    Ok(())
}
