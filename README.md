# mos

Dotfiles manager with multi-machine, multi-profile overlay support.

![mos demo: link dotfiles, switch profiles, sync, and set up a second machine](assets/demo.gif)

## Install

```sh
cargo install --git https://github.com/ionut-t/mos
```

## How it works

Files live in a three-layer structure inside your dotfiles repo:

```
~/.dotfiles/
  base/          # shared across all machines and profiles
  profiles/      # profile-specific overrides
  hosts/         # machine-specific overrides
  mos.toml       # config
```

When linking, `host` beats `profile` beats `base`. The winning file is symlinked to its target.

## Setup

```sh
mos init          # creates the directory structure and mos.toml
```

## Usage

```sh
mos link                      # link all modules in the active profile
mos link <module>             # link a single module
mos unlink <module>           # remove symlinks for a module
mos status                    # show linked modules and drift

mos profile list              # list profiles
mos profile switch <name>     # switch active profile
mos profile create <name>     # create a new profile interactively
mos profile override <module> # copy base files into the active profile for editing

mos host list                 # list registered hosts
mos host register             # register this machine interactively
mos host info                 # show this host's config

mos deps check [module]       # show which dependencies are installed
mos deps install [module]     # install missing dependencies
mos deps upgrade [module]     # upgrade installed dependencies
```

## mos.toml

`[settings]` and `[hosts]` are optional: `dotfiles_dir` defaults to the directory containing `mos.toml`, and `package_manager` is auto-detected.

The `[hosts]` entry and the `hosts/<hostname>/` layer are picked by the machine's hostname. Set the `MOS_HOSTNAME` environment variable to use a different name; it must be a single directory name.

Modules default to `source = "<name>"` and `target = "~/.config/<name>"`. Directories under `base/` (or `profiles/*/` / `hosts/*/`) don't need a `[modules.*]` entry unless they override `source`/`target`, restrict `os`, or declare `deps`.

```toml
# Optional: only needed to set default_profile or override auto-detection
[hosts."my-mac.local"]
default_profile = "home"

[profiles.base]
modules = ["zsh", "nvim", "tmux", "yazi"]
deps    = ["ripgrep", "bat"] # packages with no module

[profiles.home]
extends = "base"
modules = ["aerospace"]

[profiles.work]
extends = "base"
modules = ["slack"]
deps    = ["jq"]

[modules.zsh]
source = "zsh/.zshrc"
target = "~/.zshrc"
deps   = ["fzf", "eza", "zoxide"]

[modules.tmux]
deps = [
  "tmux",
  { name = "tsm", install = "cargo install tsm" },
  { name = "tpm", check = "test -d ~/.tmux/plugins/tpm", install = "git clone https://github.com/tmux-plugins/tpm ~/.tmux/plugins/tpm", upgrade = "git -C ~/.tmux/plugins/tpm pull --ff-only" },
]

[modules.yazi]
deps = [
  "yazi",
  "ffmpeg",
  { brew = "sevenzip", apt = "7zip" },
  { brew = "poppler",  apt = "poppler-utils" },
  { brew = "fd",       apt = "fd-find" },
  { brew = "resvg" }, # skipped on apt
]

[modules.aerospace]
os   = "macos"
deps = ["nikitabobko/tap/aerospace"]
```

`extends` inherits the parent's `modules` and `deps`. It doesn't inherit files from `profiles/<parent>/` or the parent's `untracked` list.

## Dependencies

Every entry in a profile's or module's `deps` list is one of three forms:

| Form     | Example                                                                            |
| -------- | ---------------------------------------------------------------------------------- |
| String   | `"git"` or `"nikitabobko/tap/aerospace"`                                           |
| Platform | `{ brew = "sevenzip", apt = "7zip" }` or `{ brew = "resvg" }`                      |
| Command  | `{ name = "x", install = "...", check = "...", upgrade = "...", os = "linux" }`    |

Strings and platform maps are installed and upgraded via the host's package manager (`brew` or `apt`). Omitting a platform key skips that dependency on the other manager.

### Third-party Homebrew taps

Homebrew 7+ refuses to load formulae and casks from taps you haven't trusted. Use a fully-qualified name (`user/tap/pkg`) and `mos deps install` runs `brew tap` and `brew trust --tap` before installing:

```toml
deps = ["felixkratz/formulae/borders", "nikitabobko/tap/aerospace"]
```

### Command dependencies

Command entries run shell commands for anything outside `brew`/`apt` (such as `cargo`, `go`, git clones, or curl installers):

- `check` exits 0 when the dependency is installed. Defaults to checking `name` on `PATH`.
- `upgrade` runs on `mos deps upgrade`. Defaults to `install` when omitted.
- `os` optionally restricts the dependency to `"macos"` or `"linux"`.

`mos deps upgrade` upgrades only installed packages declared in the active profile (or the specified module).
