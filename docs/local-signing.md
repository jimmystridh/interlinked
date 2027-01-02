# Local macOS signing

Interlinked uses a self-signed identity for builds you run on your own Mac.
The normal build looks up exactly one valid identity named
`Interlinked Local Development` in your login Keychain. It stops if the
identity is missing or ambiguous. It never creates or replaces a key during a build.

## Set up once per Mac

Run from the repository root in your own macOS account.

```sh
crates/interlinked/local-signing.sh --setup
```

Approve the macOS trust prompt for the new certificate. Setup generates a
3072-bit RSA key and a ten-year certificate in a private temporary directory.
It imports the key as non-exportable, authorizes `/usr/bin/codesign` to use it,
removes the temporary files and sets a user-level trust rule for code signing
only. This trust applies to code signed with the key, so keep the login Keychain
secure. No key or password belongs in Git. Running setup again with a valid
identity prints the same fingerprint.

## Build and update

```sh
crates/interlinked/bundle.sh
```

Run `crates/interlinked/bundle.sh --install` from a clean checkout for the
first installation. The script signs the helper and verifies the whole bundle.
If Interlinked is running, the verified copy waits for a full quit (⌘Q).
Let the swap finish before reopening. Closing a window leaves the app running.

## Prepare a local test release

Use this workflow once the signed app is installed and the
[local checkout is configured](#checking-for-updates). Run the repository
checks and commit the changes. If a merge is needed, follow the user's merge
instructions. The app reads committed history from the configured repository
even when an agent works in a different worktree. It always reads local
`main`, regardless of which branch is checked out. Uncommitted edits and
commits only on `origin/main` are excluded. Any newer descendant can trigger
an offer, including a documentation-only commit.

From the checkout containing the change, run the following in a shell.
Replace `HEAD` with the intended commit if necessary.

```sh
(
  set -e
  repo=$(defaults read dev.interlinked.desktop InterlinkedUpdateRepository)
  plist=/Applications/Interlinked.app/Contents/Info.plist
  installed=$(plutil -extract InterlinkedRevision raw "$plist")
  intended=$(git rev-parse --verify 'HEAD^{commit}')
  candidate=$(git -C "$repo" rev-parse --verify 'refs/heads/main^{commit}')
  git -C "$repo" merge-base --is-ancestor "$intended" "$candidate"
  git -C "$repo" merge-base --is-ancestor "$installed" "$candidate"
  if [ "$installed" = "$candidate" ]; then
    echo "Already installed: $installed"
  else
    git -C "$repo" log -1 --format='Ready for local testing: %H %s' "$candidate"
  fi
)
```

If either ancestry check fails, stop and inspect the history. The intended
change may still be on a feature branch, or the installed build may be ahead
of or diverged from local `main`. Do not reset the checkout to force an offer.
A newer local `main` may include other changes, so report its exact tip and
subject to the tester. No release tag or hosted artifact is required.

To test immediately, choose **Interlinked → Check for Updates…** below
**About Interlinked**. Confirm that the offered revision matches the candidate,
then choose **Build and Install on Quit**. Wait for the ready message, quit
with ⌘Q and reopen the installed app after the swap. Verify the signed app
and compare the printed revision with the candidate recorded above.

```sh
codesign --verify --deep --strict /Applications/Interlinked.app
plutil -extract InterlinkedRevision raw /Applications/Interlinked.app/Contents/Info.plist
```

## Checking for updates

In the signed release, choose **Interlinked → Check for Updates…** or the
same command in the menu bar status item. Without a hosted feed, the first
manual check asks for a trusted Interlinked checkout. You can configure it
before launch from the repository root.

```sh
defaults write dev.interlinked.desktop InterlinkedUpdateRepository -string "$(git rev-parse --show-toplevel)"
```

Local mode takes precedence over a hosted feed. It checks the **local main**
branch when the app is active, at most once every six hours. It never fetches,
pulls or checks out a branch. Advance local main as usual. A build on a feature
branch will wait until main includes its commit. If the histories diverge,
the manual check explains why no update can be installed.

The prompt shows the checkout, revisions and commit subject. Choose **Remind
Me Later**, **Skip This Version** or **Build and Install on Quit**. A manual
check also shows skipped versions. Approval runs the selected commit’s build
code with your account’s privileges. Only select a repository you trust.
The updater exports that commit to a temporary directory, builds with Cargo
and your local signing identity, and checks the bundle ID, signature and
revision before staging. Keep the app open while it builds. A build may
download dependencies. See `~/Library/Caches/dev.interlinked.desktop/update-build.log`
if it fails. Dirty or unversioned builds need a clean signed installation first.

To turn off scheduled local checks or remove the local override, use the
corresponding command and relaunch. Set the first value to `NO` to re-enable.

```sh
defaults write dev.interlinked.desktop InterlinkedDisableUpdateChecks -bool YES
defaults delete dev.interlinked.desktop InterlinkedUpdateRepository
```

### Publishing a hosted feed

A release publisher can bundle [Sparkle](https://sparkle-project.org/documentation/)
by setting all three variables below. Use the public key from Sparkle’s
`generate_keys`, keep its private counterpart in the publisher’s Keychain and
increase the build number on every release. The normal local build needs
none of these settings.

```sh
INTERLINKED_UPDATE_FEED="https://updates.example.org/appcast.xml" \
INTERLINKED_UPDATE_PUBLIC_KEY="$SPARKLE_PUBLIC_KEY" \
INTERLINKED_BUILD_NUMBER=101 crates/interlinked/bundle.sh
```

The packaging script verifies the pinned Sparkle download and embeds its
framework and license. Use Sparkle’s [publishing tools](https://sparkle-project.org/documentation/publishing/)
to sign the archive and publish the appcast and archive over HTTPS. Sparkle
checks automatically and asks before installation. No feed is provided by
this repository. These local signing instructions do not replace Developer
ID signing and notarization for public distribution.

## Build variants

Keep one installed release. Avoid launching a backup or moving a running app
to a backup path. macOS can attribute requests from tools it started to that
path. Use these variants for side-by-side testing.

| Build option | Path under target | Bundle identifier |
|---|---|---|
| Default | `release/bundle/Interlinked.app` | `dev.interlinked.desktop` |
| `--preview` | `release/bundle/Interlinked Mobile Preview.app` | `dev.interlinked.desktop.preview` |
| `--debug` | `debug/bundle/Interlinked Debug.app` | `dev.interlinked.desktop.debug` |

For disposable builds without a login identity, pass `--ad-hoc`. This adds
` Ad Hoc` to the app name and `.adhoc` to the identifier. Keep those builds
out of the release install path. Raw `cargo run` binaries also lack this stable
identity. These builds are for local use and do not provide Apple notarization.

## Check continuity

Before replacing a signed release, check the candidate against the installed
app's designated requirement. Run this after the first migration from ad hoc.

```sh
requirement=$(codesign -d -r- /Applications/Interlinked.app 2>&1 | sed -n 's/^designated => //p')
test -n "$requirement" && codesign --verify --deep --strict -R="$requirement" target/release/bundle/Interlinked.app
```

The requirement should identify the release bundle and the same leaf
certificate across rebuilds. The code hash can change. macOS may prompt once
after migration, separately for previews, or when a tool first accesses a
protected resource. Signing grants no Documents or App Management permission.
Only approve access you intended.

## Troubleshooting

Run `crates/interlinked/local-signing.sh` to print the identity fingerprint.
If lookup fails, unlock the login Keychain and check My Certificates in
Keychain Access. Check for duplicate names, expiry and a missing private key.
If setup stopped at the trust dialog, verify the certificate's SHA-256
fingerprint against the setup output before setting only Code Signing to
Always Trust. Leave other trust policies at their defaults.

If the key is lost or the certificate expires, remove the obsolete local
identity and its trust setting in Keychain Access after checking the fingerprint,
then run setup again. A new certificate changes the requirement even with the
same name. Expect fresh permission decisions. Avoid resetting the privacy
database or granting broad access as a workaround.
