# リリース手順

1. [Cargo.toml](../Cargo.toml) のバージョンを上げる
2. `mise run check` で Cargo.lock の更新と最終確認をする
3. [CHANGELOG.md](../CHANGELOG.md) の Unreleased と内容の間にバージョンの見出しを入れる(例: `## [0.4.1] - 2026-12-11`)
4. `mise run about` を実行して [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) を更新する
5. `git add .`
6. `git commit -m "chore: release v<version>"`
7. `git tag v<version>`
8. `git push origin main v<version>`

これで CI が走って成功すれば完了。
