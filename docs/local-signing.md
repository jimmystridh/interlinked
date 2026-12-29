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

The script signs the embedded suggestion helper first and verifies the whole
bundle. Finish active turns and quit Interlinked with Command-Q before replacing
the installed app. Run the following in a separate terminal.

```sh
ditto target/release/bundle/Interlinked.app /Applications/Interlinked.app
codesign --verify --deep --strict --verbose=2 /Applications/Interlinked.app
open /Applications/Interlinked.app
```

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
