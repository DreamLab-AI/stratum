REV := a3ff3dde865faa6f8a32d51a4bebb9075b33bd49
DIGEST := d4d52a4f0188ef69d13ec19f92f5fd71cc40b367aa158c11131106f8c3094f0e
ARCHIVE ?= statcraft-$(REV).tar.gz
BUILD ?= build
.PHONY: prepare test release

prepare: $(ARCHIVE)
	printf '%s  %s\n' "$(DIGEST)" "$(ARCHIVE)" | sha256sum -c -
	mkdir "$(BUILD)"
	tar -xzf "$(ARCHIVE)" --strip-components=1 -C "$(BUILD)"
	cp workspace.Cargo.toml "$(BUILD)/Cargo.toml"
	cp Cargo.lock "$(BUILD)/Cargo.lock"
	cp -R statcraft_run "$(BUILD)/crates/"

statcraft-$(REV).tar.gz:
	curl --fail --location --proto '=https' --output "$@" "https://codeload.github.com/kobaltgit/StatCraft/tar.gz/$(REV)"

test:
	cd "$(BUILD)" && cargo test --locked --workspace

release:
	cd "$(BUILD)" && cargo build --locked --release -p statcraft_run
