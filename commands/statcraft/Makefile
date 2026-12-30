REV := a3ff3dde865faa6f8a32d51a4bebb9075b33bd49
DIGEST := d4d52a4f0188ef69d13ec19f92f5fd71cc40b367aa158c11131106f8c3094f0e
ARCHIVE ?= statcraft-$(REV).tar.gz
BUILD ?= build
# The one change to the engine: its spreadsheet reader, past RUSTSEC-2026-0436
# and RUSTSEC-2026-0628. When an engine release asks for calamine 0.41 or later,
# drop these three lines, the three in `prepare` that use them, and what NOTICE
# and README.md say of the change.
ENGINE_IO = $(BUILD)/crates/statcraft_io/Cargo.toml
CALAMINE_ENGINE := calamine = "0.37"
CALAMINE_HERE := calamine = "0.41"

.PHONY: prepare test release

prepare: $(ARCHIVE)
	printf '%s  %s\n' "$(DIGEST)" "$(ARCHIVE)" | sha256sum -c -
	mkdir "$(BUILD)"
	tar -xzf "$(ARCHIVE)" --strip-components=1 -C "$(BUILD)"
	test "$$(grep -Fxc '$(CALAMINE_ENGINE)' "$(ENGINE_IO)")" = 1 || { echo 'the engine no longer asks for $(CALAMINE_ENGINE): drop or review the change in this Makefile' >&2; exit 1; }
	sed -i 's/^$(CALAMINE_ENGINE)$$/$(CALAMINE_HERE)/' "$(ENGINE_IO)"
	test "$$(grep -Fxc '$(CALAMINE_HERE)' "$(ENGINE_IO)")" = 1
	cp workspace.Cargo.toml "$(BUILD)/Cargo.toml"
	cp Cargo.lock "$(BUILD)/Cargo.lock"
	cp -R statcraft_run "$(BUILD)/crates/"

statcraft-$(REV).tar.gz:
	curl --fail --location --proto '=https' --output "$@" "https://codeload.github.com/kobaltgit/StatCraft/tar.gz/$(REV)"

test:
	cd "$(BUILD)" && cargo test --locked --workspace

release:
	cd "$(BUILD)" && cargo build --locked --release -p statcraft_run
