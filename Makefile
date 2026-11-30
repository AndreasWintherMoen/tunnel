.DEFAULT_GOAL := help

# Cargo commands share a target directory. Serialize Make recipes even with -j;
# Cargo still compiles dependencies in parallel internally.
.NOTPARALLEL:

PORT ?= 3000
SUBDOMAIN ?= local
SERVER ?= ws://127.0.0.1:2999/
REQUEST_PATH ?= /
PYTHON ?= python3.15
export PORT SUBDOMAIN SERVER REQUEST_PATH

.PHONY: help build release release-server release-client check test smoke verify audit \
        fmt-check lint server client demo-server request fmt clean bump-patch release-version-check

##@ Overview
help: ## Show commands, configuration, and examples (the default target)
	@color=0; \
	if [ -t 1 ] && [ "$$TERM" != dumb ] && [ -z "$$NO_COLOR" ]; then color=1; fi; \
	awk -v color="$$color" ' \
		BEGIN { \
			if (color) { bold = "\033[1m"; cyan = "\033[36m"; dim = "\033[2m"; reset = "\033[0m" } \
			printf "\n%sTUNNEL%s  Local development commands\n", bold, reset; \
			printf "%sUsage:%s make <target> [NAME=value ...]\n", dim, reset; \
		} \
		/^##@ / { printf "\n%s%s%s\n", bold, substr($$0, 5), reset } \
		/^[a-zA-Z0-9_-]+:.*## / { \
			split($$0, parts, ":"); description = $$0; sub(/^.*## /, "", description); \
			printf "  %s%-18s%s %s\n", cyan, parts[1], reset, description; \
		} \
		END { \
			printf "\n%sConfiguration%s  Override with NAME=value (current values below)\n", bold, reset; \
			printf "  %-18s %-28s %s\n", "PORT", ENVIRON["PORT"], "Local app / demo server port"; \
			printf "  %-18s %-28s %s\n", "SUBDOMAIN", ENVIRON["SUBDOMAIN"], "Tunnel name; empty lets client choose randomly"; \
			printf "  %-18s %-28s %s\n", "SERVER", ENVIRON["SERVER"], "Client WebSocket server URL"; \
			printf "  %-18s %-28s %s\n", "REQUEST_PATH", ENVIRON["REQUEST_PATH"], "Path/query for the local request command"; \
			printf "  %-18s %s\n", "RUST_LOG", "Optional log filter, e.g. tunnel_server=debug"; \
			printf "  %-18s %s\n", "PYTHON", "Python 3.15 executable (default: python3.15)"; \
			printf "  %-18s %s\n", "NO_COLOR=1", "Disable help colors"; \
			printf "\n%sExamples%s\n", bold, reset; \
			printf "  make verify\n"; \
			printf "  make server                         # Terminal 1\n"; \
			printf "  make demo-server                    # Terminal 2 (or run your own app)\n"; \
			printf "  make client                         # Terminal 3\n"; \
			printf "  make request                        # Terminal 4\n"; \
			printf "  make client PORT=4985 SUBDOMAIN=test SERVER=wss://tunnel.winthermoen.no/\n\n"; \
		}' $(MAKEFILE_LIST)

##@ Build
build: ## Build the workspace in debug mode
	cargo build --locked --workspace

release: release-version-check ## Build both optimized binaries
	cargo build --locked --release --workspace

release-server: release-version-check ## Build only the optimized tunnel-server binary
	cargo build --locked --release --bin tunnel-server

release-client: release-version-check ## Build the optimized client and install it as /usr/local/bin/tunnel
	cargo build --locked --release --bin tunnel-client
	sudo install -m 755 target/release/tunnel-client /usr/local/bin/tunnel

release-version-check:
	@python3 scripts/release_version.py $(filter release release-client release-server,$(MAKECMDGOALS))

bump-patch: ## Bump the shared patch version and update Cargo.lock
	@python3 scripts/release_version.py bump-patch

##@ Verification
check: ## Type-check all workspace targets without building binaries
	cargo check --locked --workspace --all-targets

test: ## Run workspace tests and release version checks
	cargo test --workspace --locked
	python3 scripts/test_release_version.py

# Python closes inherited jobserver descriptors before launching Cargo.
smoke: ## Run the local end-to-end test (requires free port 2999)
	env -u MAKEFLAGS -u MFLAGS -u CARGO_MAKEFLAGS $(PYTHON) scripts/smoke_test.py

verify: ## Run test, then smoke, matching the CI test job
	@$(MAKE) --no-print-directory test
	@$(MAKE) --no-print-directory smoke

audit: ## Check dependencies against RustSec (requires cargo-audit)
	cargo audit --deny warnings

fmt-check: ## Check Rust formatting without changing files
	cargo fmt --all -- --check

lint: ## Run Clippy on all workspace targets
	cargo clippy --locked --workspace --all-targets

##@ Local development (run long-lived commands in separate terminals)
server: ## Run the tunnel server on 127.0.0.1:2999
	cargo run --locked --bin tunnel-server

client: ## Forward PORT using SUBDOMAIN; SERVER defaults to loopback
	cargo run --locked --bin tunnel-client -- "$$PORT" $(if $(strip $(SUBDOMAIN)),"$$SUBDOMAIN") --server "$$SERVER"

demo-server: ## Serve the current directory over HTTP on loopback at PORT
	$(PYTHON) -m http.server "$$PORT" --bind 127.0.0.1

request: ## Send an HTTP request through the local tunnel on port 2999
	curl -i -H "Host: $$SUBDOMAIN.tunnel.winthermoen.no" "http://127.0.0.1:2999$$REQUEST_PATH"

##@ Maintenance
fmt: ## Apply Rust formatting to the workspace
	cargo fmt --all

clean: ## Remove Cargo build artifacts
	cargo clean
