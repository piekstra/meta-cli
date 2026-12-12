BIN := meta
CARGO ?= cargo

.PHONY: build release test lint fmt fmt-check clean install deps smoke verify dev

# Every target that produces a binary signs it (cli-common's dev-sign.sh), so
# the code identity stays stable between builds. meta keeps one keychain
# item, the vault's key, and an ad-hoc signature would prompt for it on every
# rebuild.
build: SIGN_TARGET = target/debug/$(BIN)
build:
	$(CARGO) build
	@$(SIGN)

release: SIGN_TARGET = target/release/$(BIN)
release:
	$(CARGO) build --release
	@$(SIGN)

test:
	$(CARGO) test

lint:
	$(CARGO) clippy --all-targets -- -D warnings

fmt:
	$(CARGO) fmt

fmt-check:
	$(CARGO) fmt --check

clean:
	$(CARGO) clean

deps:
	$(CARGO) fetch

# `--locked` builds from Cargo.lock, the versions the tests and audit ran on.
install: SIGN_TARGET = $${CARGO_INSTALL_ROOT:-$$HOME/.cargo}/bin/$(BIN)
install:
	$(CARGO) install --path . --locked --force
	@$(SIGN)

dev: SIGN_TARGET = target/debug/$(BIN)
dev:
	$(CARGO) build
	@$(SIGN)

# Offline smoke test: no network and never the real keychain or vault.
# META_KEYCHAIN_SERVICE makes the vault a test one under target/smoke-config
# with its key in a file there, and META_TEST_ROOT points every Meta host at
# a closed local port.
HERMETIC := META_KEYCHAIN_SERVICE=piekstra.meta.hermetic-tests \
	HOME=$(CURDIR)/target/smoke-config/home XDG_CONFIG_HOME=$(CURDIR)/target/smoke-config META_TEST_ROOT=http://127.0.0.1:9
smoke: build
	@./target/debug/$(BIN) --version >/dev/null
	@./target/debug/$(BIN) info >/dev/null
	@./target/debug/$(BIN) completions bash >/dev/null
	@rm -rf target/smoke-config
	@$(HERMETIC) ./target/debug/$(BIN) posts list --json >/dev/null 2>&1; \
		test $$? -eq 2 || { echo "smoke: an account command without --profile did not exit 2"; exit 1; }
	@$(HERMETIC) ./target/debug/$(BIN) profiles add smoke --json >/dev/null
	@$(HERMETIC) ./target/debug/$(BIN) profiles list --json >/dev/null
	@$(HERMETIC) ./target/debug/$(BIN) --profile smoke auth status --json >/dev/null
	@$(HERMETIC) ./target/debug/$(BIN) --profile smoke registration --json >/dev/null
	@$(HERMETIC) ./target/debug/$(BIN) --profile smoke hosting status --json >/dev/null
	@$(HERMETIC) ./target/debug/$(BIN) --profile smoke posts list --json >/dev/null 2>&1; \
		test $$? -eq 3 || { echo "smoke: a read without a sign-in did not exit 3"; exit 1; }
	@for c in "auth login" "auth status" "auth logout" "auth set-app" "auth key" registration \
		"accounts list" "posts list" "posts get" "posts create" "posts publish" "posts delete" "posts reschedule" \
		"comments list" "comments unanswered" "comments reply" api \
		"config show" "config set" "hosting set-r2" "hosting status" "hosting unset" \
		"profiles list" "profiles add" "profiles rename" "profiles remove" "profiles adopt"; do \
		./target/debug/$(BIN) $$c --help >/dev/null || exit 1; done
	@echo "smoke ok"

verify: fmt-check lint test smoke

define SIGN
if [ -x "$$HOME/Dev/cli-common/scripts/dev-sign.sh" ]; then \
	"$$HOME/Dev/cli-common/scripts/dev-sign.sh" "$(SIGN_TARGET)"; \
else echo "cli-common/scripts/dev-sign.sh not found — $(SIGN_TARGET) left ad-hoc signed"; fi
endef
