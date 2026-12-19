# Contributing to regol

Thank you for contributing to regol.

## Licensing, provenance, and sign-off

regol is licensed under Apache-2.0 (see [LICENSE](LICENSE)) and maintains strict
clean-room provenance (see [docs/PROVENANCE.md](docs/PROVENANCE.md)). Do not
copy code or data from sources with incompatible licenses (such as AGPL-3.0).

Every pull request must satisfy two requirements, verified automatically in CI
by `tools/check_dco.py`:

1. **Developer Certificate of Origin (DCO 1.1):** Sign off every commit by
   adding a `Signed-off-by` trailer matching the commit author:

   ```sh
   git commit -s
   ```

   This adds a line of the form `Signed-off-by: Your Name <you@example.com>`,
   certifying that you have the right to submit the work under the terms in
   [DCO](DCO) (https://developercertificate.org/).

   If you forgot to sign off earlier commits on your branch, you can add
   sign-offs retroactively:

   ```sh
   git rebase --signoff origin/main
   git push --force-with-lease
   ```

2. **`CONTRIBUTORS` file:** Because source tarballs, crate packages, and release
   archives may be distributed without git history and source files do not carry
   per-file copyright headers, add yourself to [CONTRIBUTORS](CONTRIBUTORS) in
   alphabetical order using either `handle (Your Name)` or `Your Name`, matching
   the name in your `Signed-off-by` trailer.

## Local checks before opening a pull request

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-features
```
