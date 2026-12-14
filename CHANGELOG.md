# Changelog

## Unreleased

- New: Markdown files open rendered in the file viewer, with a Rendered | Source switch; Markdown links in a chat open there too, instead of in another app.
- New: Chasm updates itself. The app downloads a new release in the background, shows its release notes, and restarts into it with agents and terminals still running.
- New: `chasm update` installs the latest release from the command line; `chasm update --check` only says whether there is one.
- New: Chasm → Check for Updates… and What's New, also in the command palette. `updates.check: false` in config.yaml turns off the background check.
- New: `chasm changelog` prints the release notes; `--since VERSION` prints only the releases after VERSION.
