# Fork recipes. Imported by justfile.

# Debug build, run against the separate herdr-dev server (never an installed one).
[unix]
dev *args:
    env -u HERDR_SOCKET_PATH -u HERDR_CLIENT_SOCKET_PATH cargo run --locked -- {{args}}

# Run tests whose name matches FILTER.
t filter:
    cargo nextest run --locked -E 'test(/{{filter}}/)' --status-level fail --failure-output final

# Everything CI runs on Linux.
[unix]
gate: lint
    cargo nextest run --locked --no-fail-fast --status-level fail --final-status-level fail --failure-output final --success-output never
    just maintenance-test
    just ui-hot-path-architecture-test
    just integration-assets-test
    just docs-contract-test

# Stripped, thin-LTO binary at target/ship/herdr.
[unix]
ship:
    cargo build --locked --profile ship
