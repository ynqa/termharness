# Contributing to termharness

We welcome contributions to "termharness" and greatly appreciate your help in making
this project even better. Here's a quick guide to get you started.

## How to Contribute

1. **Fork the Repository**: Click the "Fork" button at the top right of the
[termharness repository](https://github.com/ynqa/termharness) to create a copy of the
project in your GitHub account.

2. **Clone the Repository**: On your local machine, open a terminal and run the
following command, replacing `<your_username>` with your GitHub username:

```bash
git clone https://github.com/<your_username>/termharness.git
```

3. **Create a Branch**: Before making any changes, create a new branch for your
work:

```bash
git checkout -b your-branch-name
```

4. **Make Changes**: Make your desired code changes, bug fixes, or feature
additions.

5. **Commit Your Changes**: Commit your changes with a clear and concise message
explaining the purpose of your contribution:

```bash
git commit -m "Your commit message here"
```

6. **Push to Your Fork**: Push your changes to your forked repository on GitHub:

```bash
git push origin your-branch-name
```

7. **Create a Pull Request (PR)**: Open the
[termharness Pull Request page](https://github.com/ynqa/termharness/pulls) and click the
"New Pull Request" button. Compare and create your PR by following the prompts.

8. **Review and Discuss**: Your PR will be reviewed by project maintainers, who
may provide feedback or request further changes. Be prepared for discussion and
updates.

9. **Merging**: Once your PR is approved and passes any necessary tests, a
project maintainer will merge it into the main repository.

## Check the library and CLI

Use stable Rust with the `rustfmt` and `clippy` components, Python 3 for
the CLI acceptance test, and `zsh` for the existing terminal regression
tests. Use a UTF-8 locale so that zsh measures the Unicode prompt correctly.
Run these commands from the repository root.

```sh
cargo fmt --all -- --check
cargo build --locked --no-default-features --lib
cargo test --locked --no-default-features
cargo clippy --locked --no-default-features --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-default-features --no-deps
cargo build --locked --features cli
cargo test --locked --features cli
cargo clippy --locked --features cli --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --features cli --no-deps
python3 tests/acceptance/cli.py target/debug/termharness "$(mktemp -d)/acceptance"
```

The acceptance test runs the built executable in a fresh directory. It checks
the tutorial examples, exit statuses, and report contents. You can pass a
cleanly installed `termharness` executable to the same script.

## CI reports

The [CI workflow](.github/workflows/ci.yml) runs the library and CLI checks
on macOS and Linux. It checks that the tutorial's deliberate mismatch exits
with status 1. An unexpected exit status fails the check.

Open the workflow run in GitHub Actions. Download the
`termharness-reports-<runner>` artifact under **Artifacts** and extract it.
Open the `report.html` files in the `reports/pass` and `reports/fail`
directories. The artifact also contains the corresponding JSON reports and
the recorded console output.

To retain reports in your own GitHub Actions workflow, install the CLI in
an earlier step and run your scenarios with a new destination. The upload
step still runs if a scenario fails, and the test step keeps its failure
status.

```yaml
- name: Test terminal scenarios
  run: termharness run scenarios/ --report-dir target/termharness-ci

- name: Upload terminal test report
  if: ${{ !cancelled() }}
  uses: actions/upload-artifact@v7
  with:
    name: terminal-test-report
    path: target/termharness-ci/
```

## Code of Conduct

Please adhere to our [Code of Conduct](CODE_OF_CONDUCT.md) when participating in
this project. We aim to create a respectful and inclusive community for all
contributors.

Thank you for considering contributing to "termharness"!
