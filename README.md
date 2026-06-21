# dirtrack

`dirtrack` is a direnv-like shell helper that activates trusted shell snippets
based on your current directory. Unlike direnv, the rules live in global XDG
configuration rather than inside project directories.

## Install

```sh
cargo install --path .
```

## Shell Setup

Bash:

```sh
eval "$(dirtrack hook bash)"
```

Zsh:

```sh
eval "$(dirtrack hook zsh)"
```

Put the appropriate line in your shell startup file.

## Configuration

The default config file is:

```text
~/.config/dirtrack/config.toml
```

Example:

```toml
version = 1

[[rules]]
name = "work-api"
paths = ["~/src/work/api/**"]
snippet = "snippets/work-api.sh"
```

Snippet paths are resolved relative to `~/.config/dirtrack/` unless they are
absolute. Path patterns support `~`, absolute paths, `*`, `?`, and `**`.

When more than one rule matches, `dirtrack` uses the most specific matching
pattern. Specificity is the length of the expanded pattern string. Exact ties
use the first rule in the config file.

## Notifications

By default, `dirtrack` prints a short message when a rule activates or
deactivates:

```text
dirtrack: activated work-api
dirtrack: deactivated work-api
```

Disable this in config:

```toml
version = 1
notify = false
```

You can also override it per shell session:

```sh
export DIRTRACK_NOTIFY=0  # disable
export DIRTRACK_NOTIFY=1  # enable
```

## Snippets

Snippets are sourced in the live shell, so exported environment variables and
aliases become available immediately:

```sh
export AWS_PROFILE=work
export PATH="$HOME/src/work/api/bin:$PATH"
alias api-test='cargo test -p api'
```

When leaving a matching directory, `dirtrack` reverts exported environment
variables and aliases changed by the snippet. It does not track functions,
shell options, current-directory changes, shell variables that are not exported,
or other shell side effects.

Avoid `exit` in snippets because it exits the interactive shell that sourced
the snippet. Prefer `return 1` for failure.

## Commands

Validate the default config:

```sh
dirtrack check
```

Validate a specific config file:

```sh
dirtrack check --config /path/to/config.toml
```

Show the rule that would activate for a directory:

```sh
dirtrack match ~/src/work/api --json
```

No match prints `null`.

## Trust Model

V1 assumes your global `~/.config/dirtrack/` config and snippets are trusted.
There is no per-directory allowlist and no project-local trust prompt.
