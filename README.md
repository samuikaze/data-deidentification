# deid

<!-- markdownlint-disable MD028 -->
<!-- markdownlint-disable MD033 -->

English | [繁體中文](docs/README.zh-TW.md)

An offline data de-identification tool. It replaces sensitive terms in text
files according to a mapping table, and can restore them using a reverse map
file.

## Build

A stable Rust toolchain is required.

```bash
cargo build --release
cargo test
```

## macOS app

Double-clicking a bare executable on macOS opens it in Terminal. Build an app
bundle instead:

```bash
./scripts/bundle-macos.sh
open target/release/DEID.app
```

The app stores its settings in `~/Library/Application Support/deid/`. It is
signed ad hoc, so other Macs will block it unless you sign it with a Developer ID
and notarize it.

To uninstall it from `/Applications` or `~/Applications`, quit the app and run
the script below. Add `--purge` to delete the settings file too, which the
command line tool also uses.

```bash
./scripts/uninstall-macos.sh
```

## Container

The image contains the command line tool only and works with Podman or Docker.
Mount the data folder at `/work` and use relative paths.

```bash
podman build -t deid-cli .
podman run --rm -it --network none -v "$PWD:/work" deid-cli \
  convert ./project --table words.csv --map job.deidmap --output out
```

Add `--lang zh-TW` for Traditional Chinese, and `-e TZ=Asia/Taipei` for local
log timestamps. On Linux add `-u "$(id -u):$(id -g)"` so that output files
belong to you. Do not use `-u` with a Windows folder mounted into the container,
because changing file permissions fails there.

## Distribution

Ship these from `target/release/`:

- `deid` (`deid.exe` on Windows), the graphical interface
- `deid-cli` (`deid-cli.exe` on Windows), the command line tool
- the `lang/` folder

Either executable can be shipped alone, as long as `lang/` sits next to it.

## Languages

Copy `lang/en.toml` to `lang/<language-code>.toml`, translate `name` and the
messages, and place the file next to the executable. No rebuild is needed.
`{...}` marks a placeholder and must be kept as is.

If the embedded font lacks characters for your language, put a font file in
`lang/` and add `font = "font-file-name"` at the top of the language file.

## Settings

`config.toml` is created next to the executable on first launch. If that folder
is not writable, it is stored in the user folder instead:

- Windows `%APPDATA%\deid\config.toml`
- macOS `~/Library/Application Support/deid/config.toml`
- Linux `$XDG_CONFIG_HOME/deid/config.toml`, or `~/.config/deid/config.toml`

A file in the user folder takes precedence, so a read-only `config.toml` next to
the executable can provide defaults. The options window shows which file is in
use and can remove the config files, as can `deid-cli remove-config --yes`. `language`
defaults to `auto` (follow the system language), and `show_log` controls whether
the log is shown. Both can be changed in the options window of the GUI and are
saved when you press OK. On the command line, `--lang` and `--log` apply to a
single run.

## Usage

Run `deid` for the graphical interface. Command line examples:

```bash
deid-cli preview ./project --table words.csv --plan plan.csv
deid-cli convert ./project --table words.csv --map ./job.deidmap --output ./out
deid-cli apply plan.csv ./project --table words.csv \
  --map ./job.deidmap --output ./out
deid-cli restore ./out --map ./job.deidmap --output ./restored
```

The mapping table is a CSV file. `mode` can be `literal`, `ignore-case` or
`regex` or `ip`; an empty value means `literal`. `ip` matches a whole IPv4 or
IPv6 address only, so `10.0.0.1` does not match inside `10.0.0.12`.

```csv
original,replacement,mode
Acme Corp,XX Company,
(\d{4})-\d{3}-\d{3},$1-***-***,regex
```

Add `-q` or `--quiet` to hide progress and summaries. Errors are still printed
and the exit code is unchanged. An explicit `--log` still writes the log.

Run `deid-cli <command> --help` for all options.

## IP addresses

In the GUI, use the IP address card to scan, then tick the addresses to replace.
On the command line, `scan-ip` writes a rule table with one `ip` row per address.
Delete the rows you want to keep unchanged, then convert with that table:

```bash
deid-cli scan-ip ./project --table words.csv --output rules.csv
deid-cli convert ./project --table rules.csv --map ./job.deidmap --output ./out
```

`--table` is optional and copies your existing rules into the new table. Loopback,
unspecified and netmask addresses are listed but not added. Suggested
replacements come from the ranges reserved for documentation.

## Notes

- Reverse map files, rule tables, hit lists, job reports and backups contain
  sensitive data. Do not deliver them together with the converted files.
- A single match cannot span multiple lines.

## Third-party assets

The embedded Noto Sans TC font is licensed under the
[SIL Open Font License 1.1](crates/deid-gui/assets/OFL.txt).
