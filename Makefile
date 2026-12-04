.PHONY: app dmg

# Universal, ad-hoc signed ferris-git.app in target/release/bundle/.
app:
	scripts/build-app.sh

# The app in a drag-to-Applications .dmg, with its SHA-256.
dmg: app
	scripts/build-dmg.sh
