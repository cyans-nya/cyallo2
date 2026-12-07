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

# nextest skips doctests, so they run separately.
test:
    cargo nextest run --workspace
    cargo test --workspace --doc
