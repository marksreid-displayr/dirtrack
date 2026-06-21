use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand, ValueEnum};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Parser, Debug)]
#[command(version, about = "Activate trusted global shell snippets by directory")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Print shell integration code.
    Hook { shell: Shell },
    /// Show the rule that would activate for DIR.
    Match {
        dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Validate the dirtrack configuration.
    Check {
        #[arg(long)]
        config: Option<PathBuf>,
    },
    #[command(hide = true)]
    MatchName { dir: PathBuf },
    #[command(hide = true)]
    Snippet { dir: PathBuf },
    #[command(hide = true)]
    Diff {
        shell: Shell,
        before_env: PathBuf,
        after_env: PathBuf,
        before_alias: PathBuf,
        after_alias: PathBuf,
    },
    #[command(hide = true)]
    NotifyEnabled,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Shell {
    Bash,
    Zsh,
}

#[derive(Debug, Deserialize)]
struct RawConfig {
    version: u32,
    #[serde(default = "default_notify")]
    notify: bool,
    #[serde(default)]
    rules: Vec<RawRule>,
}

fn default_notify() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct RawRule {
    name: String,
    paths: Vec<String>,
    snippet: String,
}

#[derive(Debug)]
struct Config {
    notify: bool,
    rules: Vec<Rule>,
}

#[derive(Debug)]
struct Rule {
    name: String,
    patterns: Vec<String>,
    snippet: PathBuf,
    matcher: GlobSet,
    order: usize,
}

#[derive(Debug, Serialize)]
struct MatchOutput {
    name: String,
    snippet: String,
    pattern: String,
}

#[derive(Debug)]
struct RuleMatch<'a> {
    rule: &'a Rule,
    pattern: &'a str,
}

#[derive(Debug, Error)]
enum ConfigError {
    #[error("unsupported config version {0}; expected version = 1")]
    Version(u32),
}

pub fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Hook { shell } => print_hook(shell),
        Command::Match { dir, json } => match_cmd(dir, json),
        Command::Check { config } => check_cmd(config),
        Command::MatchName { dir } => {
            let config = load_default_config()?;
            if let Some(found) = find_match(&config, &dir)? {
                println!("{}", found.rule.name);
                Ok(())
            } else {
                std::process::exit(1);
            }
        }
        Command::Snippet { dir } => {
            let config = load_default_config()?;
            if let Some(found) = find_match(&config, &dir)? {
                println!("{}", found.rule.snippet.display());
                Ok(())
            } else {
                std::process::exit(1);
            }
        }
        Command::Diff {
            shell,
            before_env,
            after_env,
            before_alias,
            after_alias,
        } => {
            let script = diff_snapshots(
                shell,
                &fs::read_to_string(before_env)?,
                &fs::read_to_string(after_env)?,
                &fs::read_to_string(before_alias)?,
                &fs::read_to_string(after_alias)?,
            );
            print!("{script}");
            Ok(())
        }
        Command::NotifyEnabled => {
            let config = load_default_config()?;
            if config.notify {
                Ok(())
            } else {
                std::process::exit(1);
            }
        }
    }
}

fn print_hook(shell: Shell) -> Result<()> {
    let code = match shell {
        Shell::Bash => bash_hook(),
        Shell::Zsh => zsh_hook(),
    };
    print!("{code}");
    Ok(())
}

fn match_cmd(dir: Option<PathBuf>, json: bool) -> Result<()> {
    if !json {
        bail!("match requires --json");
    }
    let dir = dir.unwrap_or(env::current_dir()?);
    let config = load_default_config()?;
    if let Some(found) = find_match(&config, &dir)? {
        let output = MatchOutput {
            name: found.rule.name.clone(),
            snippet: found.rule.snippet.display().to_string(),
            pattern: found.pattern.to_string(),
        };
        println!("{}", serde_json_like(&output));
    } else {
        println!("null");
    }
    Ok(())
}

fn check_cmd(path: Option<PathBuf>) -> Result<()> {
    let path = path.unwrap_or(default_config_path()?);
    let config = load_config(&path)?;
    validate_config(&config)?;
    println!("ok");
    Ok(())
}

fn load_default_config() -> Result<Config> {
    load_config(&default_config_path()?)
}

fn default_config_path() -> Result<PathBuf> {
    let dir = dirs::config_dir().ok_or_else(|| anyhow!("could not locate XDG config directory"))?;
    Ok(dir.join("dirtrack").join("config.toml"))
}

fn load_config(path: &Path) -> Result<Config> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("failed to read config {}", path.display()))?;
    let raw: RawConfig = toml::from_str(&text)
        .with_context(|| format!("failed to parse config {}", path.display()))?;
    if raw.version != 1 {
        return Err(ConfigError::Version(raw.version).into());
    }

    let base_dir = path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let mut rules = Vec::with_capacity(raw.rules.len());
    for (order, raw_rule) in raw.rules.into_iter().enumerate() {
        if raw_rule.name.trim().is_empty() {
            bail!("rule at index {order} has an empty name");
        }
        if raw_rule.paths.is_empty() {
            bail!("rule '{}' must define at least one path", raw_rule.name);
        }
        let patterns = raw_rule
            .paths
            .iter()
            .map(|path| expand_path_pattern(path))
            .collect::<Result<Vec<_>>>()?;
        let matcher = build_matcher(&patterns)?;
        let snippet = resolve_snippet(&base_dir, &raw_rule.snippet);
        rules.push(Rule {
            name: raw_rule.name,
            patterns,
            snippet,
            matcher,
            order,
        });
    }
    Ok(Config {
        notify: raw.notify,
        rules,
    })
}

fn validate_config(config: &Config) -> Result<()> {
    let mut seen = HashSet::new();
    for rule in &config.rules {
        if !seen.insert(rule.name.as_str()) {
            bail!("duplicate rule name '{}'", rule.name);
        }
        if !rule.snippet.is_file() {
            bail!(
                "rule '{}' snippet does not exist: {}",
                rule.name,
                rule.snippet.display()
            );
        }
    }
    Ok(())
}

fn expand_path_pattern(input: &str) -> Result<String> {
    let expanded = shellexpand::tilde(input).into_owned();
    let path = PathBuf::from(&expanded);
    if path.is_absolute() {
        Ok(normalize_pattern_separators(&expanded))
    } else {
        let cwd = env::current_dir()?;
        Ok(normalize_pattern_separators(
            &cwd.join(path).display().to_string(),
        ))
    }
}

fn normalize_pattern_separators(input: &str) -> String {
    input.replace('\\', "/")
}

fn resolve_snippet(base_dir: &Path, input: &str) -> PathBuf {
    let expanded = shellexpand::tilde(input).into_owned();
    let path = PathBuf::from(expanded);
    if path.is_absolute() {
        path
    } else {
        base_dir.join(path)
    }
}

fn build_matcher(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder.add(Glob::new(pattern).with_context(|| format!("invalid glob '{pattern}'"))?);
    }
    Ok(builder.build()?)
}

fn find_match<'a>(config: &'a Config, dir: &Path) -> Result<Option<RuleMatch<'a>>> {
    let dir = absolutize_dir(dir)?;
    let dir = normalize_pattern_separators(&dir.display().to_string());
    let mut best: Option<RuleMatch<'a>> = None;
    for rule in &config.rules {
        for idx in rule.matcher.matches(&dir) {
            let pattern = &rule.patterns[idx];
            let replace = match &best {
                None => true,
                Some(current) => {
                    pattern.len() > current.pattern.len()
                        || (pattern.len() == current.pattern.len()
                            && rule.order < current.rule.order)
                }
            };
            if replace {
                best = Some(RuleMatch { rule, pattern });
            }
        }
    }
    Ok(best)
}

fn absolutize_dir(path: &Path) -> Result<PathBuf> {
    let expanded = shellexpand::tilde(&path.display().to_string()).into_owned();
    let path = PathBuf::from(expanded);
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(env::current_dir()?.join(path))
    }
}

fn bash_hook() -> &'static str {
    r#"# dirtrack hook for bash
__dirtrack_active_rule=""
__dirtrack_revert_file=""

__dirtrack_should_notify() {
  case "${DIRTRACK_NOTIFY:-}" in
    1|true|TRUE|yes|YES|on|ON) return 0 ;;
    0|false|FALSE|no|NO|off|OFF) return 1 ;;
  esac
  dirtrack notify-enabled >/dev/null 2>&1
}

__dirtrack_notice() {
  if __dirtrack_should_notify; then
    echo "dirtrack: $*" >&2
  fi
}

__dirtrack_revert() {
  if [ -n "${__dirtrack_revert_file:-}" ] && [ -f "$__dirtrack_revert_file" ]; then
    . "$__dirtrack_revert_file"
    rm -f "$__dirtrack_revert_file"
  fi
  __dirtrack_revert_file=""
  __dirtrack_active_rule=""
}

__dirtrack_update() {
  local __dt_next __dt_previous __dt_snippet __dt_before_env __dt_after_env __dt_before_alias __dt_after_alias __dt_revert __dt_status
  __dt_next="$(dirtrack match-name "$PWD" 2>/dev/null || true)"
  if [ "$__dt_next" = "${__dirtrack_active_rule:-}" ]; then
    return 0
  fi
  __dt_previous="${__dirtrack_active_rule:-}"
  __dirtrack_revert
  if [ -n "$__dt_previous" ]; then
    __dirtrack_notice "deactivated $__dt_previous"
  fi
  if [ -z "$__dt_next" ]; then
    return 0
  fi
  __dt_snippet="$(dirtrack snippet "$PWD" 2>/dev/null || true)"
  if [ -z "$__dt_snippet" ]; then
    return 0
  fi
  __dt_before_env="$(mktemp)"
  __dt_after_env="$(mktemp)"
  __dt_before_alias="$(mktemp)"
  __dt_after_alias="$(mktemp)"
  __dt_revert="$(mktemp)"
  export -p > "$__dt_before_env"
  alias -p > "$__dt_before_alias" 2>/dev/null || true
  . "$__dt_snippet"
  __dt_status=$?
  export -p > "$__dt_after_env"
  alias -p > "$__dt_after_alias" 2>/dev/null || true
  if [ "$__dt_status" -ne 0 ]; then
    dirtrack diff bash "$__dt_before_env" "$__dt_after_env" "$__dt_before_alias" "$__dt_after_alias" > "$__dt_revert" 2>/dev/null
    . "$__dt_revert"
    rm -f "$__dt_before_env" "$__dt_after_env" "$__dt_before_alias" "$__dt_after_alias" "$__dt_revert"
    echo "dirtrack: snippet failed for $__dt_next" >&2
    return 0
  fi
  if ! dirtrack diff bash "$__dt_before_env" "$__dt_after_env" "$__dt_before_alias" "$__dt_after_alias" > "$__dt_revert"; then
    rm -f "$__dt_before_env" "$__dt_after_env" "$__dt_before_alias" "$__dt_after_alias" "$__dt_revert"
    echo "dirtrack: failed to track activation for $__dt_next" >&2
    return 0
  fi
  rm -f "$__dt_before_env" "$__dt_after_env" "$__dt_before_alias" "$__dt_after_alias"
  __dirtrack_revert_file="$__dt_revert"
  __dirtrack_active_rule="$__dt_next"
  __dirtrack_notice "activated $__dt_next"
}

case ";${PROMPT_COMMAND:-};" in
  *";__dirtrack_update;"*) ;;
  *) PROMPT_COMMAND="__dirtrack_update${PROMPT_COMMAND:+;$PROMPT_COMMAND}" ;;
esac
__dirtrack_update
"#
}

fn zsh_hook() -> &'static str {
    r#"# dirtrack hook for zsh
__dirtrack_active_rule=""
__dirtrack_revert_file=""

__dirtrack_should_notify() {
  case "${DIRTRACK_NOTIFY:-}" in
    1|true|TRUE|yes|YES|on|ON) return 0 ;;
    0|false|FALSE|no|NO|off|OFF) return 1 ;;
  esac
  dirtrack notify-enabled >/dev/null 2>&1
}

__dirtrack_notice() {
  if __dirtrack_should_notify; then
    print -u2 "dirtrack: $*"
  fi
}

__dirtrack_revert() {
  if [ -n "${__dirtrack_revert_file:-}" ] && [ -f "$__dirtrack_revert_file" ]; then
    . "$__dirtrack_revert_file"
    rm -f "$__dirtrack_revert_file"
  fi
  __dirtrack_revert_file=""
  __dirtrack_active_rule=""
}

__dirtrack_update() {
  local __dt_next __dt_previous __dt_snippet __dt_before_env __dt_after_env __dt_before_alias __dt_after_alias __dt_revert __dt_status
  __dt_next="$(dirtrack match-name "$PWD" 2>/dev/null || true)"
  if [ "$__dt_next" = "${__dirtrack_active_rule:-}" ]; then
    return 0
  fi
  __dt_previous="${__dirtrack_active_rule:-}"
  __dirtrack_revert
  if [ -n "$__dt_previous" ]; then
    __dirtrack_notice "deactivated $__dt_previous"
  fi
  if [ -z "$__dt_next" ]; then
    return 0
  fi
  __dt_snippet="$(dirtrack snippet "$PWD" 2>/dev/null || true)"
  if [ -z "$__dt_snippet" ]; then
    return 0
  fi
  __dt_before_env="$(mktemp)"
  __dt_after_env="$(mktemp)"
  __dt_before_alias="$(mktemp)"
  __dt_after_alias="$(mktemp)"
  __dt_revert="$(mktemp)"
  export -p > "$__dt_before_env"
  alias -p > "$__dt_before_alias" 2>/dev/null || true
  . "$__dt_snippet"
  __dt_status=$?
  export -p > "$__dt_after_env"
  alias -p > "$__dt_after_alias" 2>/dev/null || true
  if [ "$__dt_status" -ne 0 ]; then
    dirtrack diff zsh "$__dt_before_env" "$__dt_after_env" "$__dt_before_alias" "$__dt_after_alias" > "$__dt_revert" 2>/dev/null
    . "$__dt_revert"
    rm -f "$__dt_before_env" "$__dt_after_env" "$__dt_before_alias" "$__dt_after_alias" "$__dt_revert"
    print -u2 "dirtrack: snippet failed for $__dt_next"
    return 0
  fi
  if ! dirtrack diff zsh "$__dt_before_env" "$__dt_after_env" "$__dt_before_alias" "$__dt_after_alias" > "$__dt_revert"; then
    rm -f "$__dt_before_env" "$__dt_after_env" "$__dt_before_alias" "$__dt_after_alias" "$__dt_revert"
    print -u2 "dirtrack: failed to track activation for $__dt_next"
    return 0
  fi
  rm -f "$__dt_before_env" "$__dt_after_env" "$__dt_before_alias" "$__dt_after_alias"
  __dirtrack_revert_file="$__dt_revert"
  __dirtrack_active_rule="$__dt_next"
  __dirtrack_notice "activated $__dt_next"
}

autoload -Uz add-zsh-hook
add-zsh-hook chpwd __dirtrack_update
add-zsh-hook precmd __dirtrack_update
__dirtrack_update
"#
}

fn diff_snapshots(
    _shell: Shell,
    before_env: &str,
    after_env: &str,
    before_alias: &str,
    after_alias: &str,
) -> String {
    let before_env = parse_exports(before_env);
    let after_env = parse_exports(after_env);
    let before_alias = parse_aliases(before_alias);
    let after_alias = parse_aliases(after_alias);

    let mut out = String::new();
    for name in changed_or_removed(&before_env, &after_env) {
        out.push_str("unset ");
        out.push_str(&name);
        out.push('\n');
        if let Some(line) = before_env.get(&name) {
            out.push_str(line);
            out.push('\n');
        }
    }
    for name in added(&before_env, &after_env) {
        out.push_str("unset ");
        out.push_str(&name);
        out.push('\n');
    }
    for name in changed_or_removed(&before_alias, &after_alias) {
        out.push_str("unalias ");
        out.push_str(&shell_quote(&name));
        out.push_str(" 2>/dev/null || true\n");
        if let Some(line) = before_alias.get(&name) {
            out.push_str(line);
            out.push('\n');
        }
    }
    for name in added(&before_alias, &after_alias) {
        out.push_str("unalias ");
        out.push_str(&shell_quote(&name));
        out.push_str(" 2>/dev/null || true\n");
    }
    out
}

fn changed_or_removed(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
) -> Vec<String> {
    before
        .iter()
        .filter(|(name, line)| after.get(*name) != Some(*line))
        .map(|(name, _)| name.clone())
        .collect()
}

fn added(before: &BTreeMap<String, String>, after: &BTreeMap<String, String>) -> Vec<String> {
    after
        .keys()
        .filter(|name| !before.contains_key(*name))
        .cloned()
        .collect()
}

fn parse_exports(text: &str) -> BTreeMap<String, String> {
    parse_named_lines(text, export_name)
}

fn parse_aliases(text: &str) -> BTreeMap<String, String> {
    parse_named_lines(text, alias_name)
}

fn parse_named_lines(
    text: &str,
    parse_name: fn(&str) -> Option<String>,
) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| parse_name(line).map(|name| (name, line.to_string())))
        .collect()
}

fn export_name(line: &str) -> Option<String> {
    let rest = line
        .strip_prefix("declare -x ")
        .or_else(|| line.strip_prefix("export "))
        .or_else(|| line.strip_prefix("typeset -x "))
        .or_else(|| line.strip_prefix("typeset -gx "))
        .or_else(|| line.strip_prefix("typeset -g -x "))?;
    let name = rest
        .split_once('=')
        .map(|(name, _)| name)
        .unwrap_or(rest)
        .trim();
    valid_shell_name(name).then(|| name.to_string())
}

fn alias_name(line: &str) -> Option<String> {
    let rest = line.strip_prefix("alias ")?;
    let (name, _) = rest.split_once('=')?;
    valid_alias_name(name).then(|| name.to_string())
}

fn valid_shell_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some('_') | Some('a'..='z') | Some('A'..='Z'))
        && chars.all(|ch| matches!(ch, '_' | 'a'..='z' | 'A'..='Z' | '0'..='9'))
}

fn valid_alias_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\0')
        && !name.chars().any(char::is_whitespace)
}

fn shell_quote(input: &str) -> String {
    format!("'{}'", input.replace('\'', "'\\''"))
}

fn serde_json_like(output: &MatchOutput) -> String {
    format!(
        "{{\"name\":{},\"snippet\":{},\"pattern\":{}}}",
        json_string(&output.name),
        json_string(&output.snippet),
        json_string(&output.pattern)
    )
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_tilde_in_patterns() {
        let home = env::var("HOME").expect("HOME set");
        assert_eq!(
            expand_path_pattern("~/src/**").unwrap(),
            format!("{home}/src/**")
        );
    }

    #[test]
    fn resolves_relative_snippets_against_config_dir() {
        let base = Path::new("/tmp/dirtrack");
        assert_eq!(
            resolve_snippet(base, "snippets/a.sh"),
            PathBuf::from("/tmp/dirtrack/snippets/a.sh")
        );
    }

    #[test]
    fn longest_pattern_wins_and_ties_keep_first_rule() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let config = config_for_rules(vec![
            ("first", vec![format!("{}/same/*", root.display())]),
            ("second", vec![format!("{}/same/*", root.display())]),
            (
                "specific",
                vec![format!("{}/same/project/**", root.display())],
            ),
        ]);
        let matched = find_match(&config, &root.join("same/project/src"))
            .unwrap()
            .unwrap();
        assert_eq!(matched.rule.name, "specific");

        let matched = find_match(&config, &root.join("same/other"))
            .unwrap()
            .unwrap();
        assert_eq!(matched.rule.name, "first");
    }

    #[test]
    fn diff_reverts_changed_added_and_removed_exports_and_aliases() {
        let before_env =
            "declare -x KEEP=\"1\"\ndeclare -x CHANGE=\"old\"\ndeclare -x REMOVE=\"gone\"\n";
        let after_env =
            "declare -x KEEP=\"1\"\ndeclare -x CHANGE=\"new\"\ndeclare -x ADD=\"new\"\n";
        let before_alias = "alias ll='ls -l'\nalias gone='echo gone'\n";
        let after_alias = "alias ll='ls -la'\nalias add='echo add'\n";

        let script = diff_snapshots(
            Shell::Bash,
            before_env,
            after_env,
            before_alias,
            after_alias,
        );
        assert!(script.contains("unset CHANGE\ndeclare -x CHANGE=\"old\""));
        assert!(script.contains("unset REMOVE\ndeclare -x REMOVE=\"gone\""));
        assert!(script.contains("unset ADD\n"));
        assert!(script.contains("unalias 'll' 2>/dev/null || true\nalias ll='ls -l'"));
        assert!(script.contains("unalias 'gone' 2>/dev/null || true\nalias gone='echo gone'"));
        assert!(script.contains("unalias 'add' 2>/dev/null || true\n"));
    }

    #[test]
    fn zsh_hook_mentions_chpwd_and_precmd() {
        let hook = zsh_hook();
        assert!(hook.contains("add-zsh-hook chpwd __dirtrack_update"));
        assert!(hook.contains("add-zsh-hook precmd __dirtrack_update"));
    }

    fn config_for_rules(rules: Vec<(&str, Vec<String>)>) -> Config {
        let mut out = Vec::new();
        for (order, (name, patterns)) in rules.into_iter().enumerate() {
            out.push(Rule {
                name: name.to_string(),
                matcher: build_matcher(&patterns).unwrap(),
                patterns,
                snippet: PathBuf::from("/tmp/snippet.sh"),
                order,
            });
        }
        Config {
            notify: true,
            rules: out,
        }
    }
}
