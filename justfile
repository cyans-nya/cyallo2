[working-directory: 'playground/web']
playground_dev:
    vp dev

[working-directory: 'playground/web']
playground_build:
    vp build

[working-directory: 'playground/web']
playground_deploy:
    vp build
    vpx cf deploy ./dist

# nextest skips doctests, so they run separately. The playground's crate is a
# workspace of its own, so `--workspace` leaves it out.
test:
    cargo nextest run --workspace
    cargo test --workspace --doc
    cargo test --manifest-path playground/wasm/Cargo.toml
