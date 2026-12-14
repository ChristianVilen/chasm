# Changelog

## Unreleased

- New: Chasm updates itself. The app downloads a new release in the background, shows its release notes, and restarts into it with agents and terminals still running.
- New: `chasm update` installs the latest release from the command line; `chasm update --check` only says whether there is one.
- New: `chasm changelog` prints the release notes; `--since VERSION` prints only the releases after VERSION.
