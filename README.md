# ferris-git

A fast, native Git GUI in the spirit of SourceTree, written in Rust with [GPUI](https://gpui.rs).

> **Status:** early preview (v0.x). It works for everyday Git, but expect rough edges. It runs `git` for every change it makes, so your repository is always in a state the command line understands.

![History with the commit graph and a commit's changes](screenshots/history.png)

## What it does

- **History:** a commit graph for all or the current branch, with branch, tag and remote labels. Select a commit to see its message and changed files with their diffs. ⌘-click a second commit to compare the two. Jump to any commit, branch or tag with ⌘L.
- **Search** commits on every branch by message, author, id, path or content.
- **File history and blame:** the commits that touched a file, and who last changed each line.
- **File Status:** staged and unstaged files, as a list or a tree. Stage or unstage a whole file, one hunk or single lines, write the message and commit (or amend), and optionally push straight after.
- **Discard safely:** discarded changes and hard resets are saved first, under *Recently discarded*, so you can put them back.
- **Branches, tags, remotes and stashes** in the sidebar, with right-click menus: check out, create, rename, delete, track, push, apply or drop.
- **Fetch, pull and push** with progress. Push with lease only, never a plain force. Sign-in prompts for HTTPS and SSH remotes, with logins saved to your keychain.
- **Merge, rebase, cherry-pick and revert:** a banner shows what's in progress, with Continue, Skip and Abort. Conflicted files show what each side did. Resolve them with *Use Mine*, *Use Theirs*, your merge tool, or by hand.
- **Interactive rebase:** reorder, squash, reword, edit or drop commits in a dialog.
- **Git Flow:** start and finish features, releases and hotfixes.
- **Commit actions:** check out a commit, branch or tag from it, cherry-pick, revert, and reset (soft, mixed, or hard with Undo).
- **Clone and tabs:** clone from a URL or pick from your GitHub and Bitbucket repositories once signed in; open several repositories as tabs.
- **Submodules and worktrees** in the sidebar: add, open and update them.
- **Patches:** create a patch from changes, or apply one.
- **Your tools:** external diff and merge tools, custom actions, and Open in Terminal, Finder or your editor.
- **Auto-fetch** in the background, so ahead/behind counts stay current.
- **Command log:** every `git` command the app ran, with its output.
- Light and dark themes that follow macOS, full keyboard control and a native menu bar.

![File Status with staged and unstaged changes](screenshots/file-status.png)

## Install

No release has been published yet. Until then, [build from source](#build-from-source). Once releases are out:

Download the `.dmg` from the [latest release](https://github.com/qanh27/ferris-git/releases/latest). Open it and drag **ferris-git** to **Applications**. It runs on macOS 13 (Ventura) or later, on Apple Silicon or Intel.

### First launch: "Open Anyway"

The app is not notarized by Apple yet; that needs a paid developer account. So the first time you open it, macOS stops it with a message like *"ferris-git" cannot be opened because Apple cannot check it for malicious software* (or *Apple could not verify…*). To open it anyway:

1. Try to open **ferris-git** once from Applications and click **Done** (or **OK**) on the warning.
2. Open **System Settings → Privacy & Security**.
3. Scroll down to the message about ferris-git and click **Open Anyway**.
4. Confirm with **Open Anyway** and your password or Touch ID.

You only do this once per version. If you're comfortable with Terminal, this does the same:

```sh
xattr -dr com.apple.quarantine /Applications/ferris-git.app
```

You can check a download first against the checksum published with it:

```sh
shasum -a 256 -c ferris-git-<version>.dmg.sha256
```

ferris-git uses the `git` already on your Mac. If you don't have it, macOS offers to install the Command Line Tools the first time it's needed, or you can install git with [Homebrew](https://brew.sh).

## Build from source

Requirements: macOS 13+, Xcode (for Metal), Rust (installed with [rustup](https://rustup.rs); `rust-toolchain.toml` pins the exact version), and `git` on your `PATH`.

```sh
cargo run -p ferris-app            # run it
cargo run -p ferris-app -- ~/code/my-repo   # open a repository straight away
make app                           # universal, ad-hoc signed ferris-git.app in target/release/bundle/
make dmg                           # ...and the .dmg with its checksum
```

`make app` also writes the third-party license notices into the app (ferris-git › About ferris-git › Third-party notices), which needs [cargo-about](https://github.com/EmbarkStudios/cargo-about): `cargo install cargo-about --locked --features cli`.

An app you build yourself isn't quarantined, so it opens without the steps above.

Logs are in `~/Library/Application Support/ferris-git/logs/` (Help › Reveal Logs). Credentials in remote URLs are masked there.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
