.PHONY: build release check test clippy fmt lint scripts-lint clean install help docker deploy catalog-generate catalog-check

help: ## Show this help
	@grep -E '^[a-zA-Z_-]+:.*?## .*$$' $(MAKEFILE_LIST) | sort | awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-15s\033[0m %s\n", $$1, $$2}'

build: ## Build debug binary
	cargo build

release: ## Build optimized release binary
	cargo build --release

check: ## Run cargo check
	cargo check

test: ## Run all tests
	RUST_MIN_STACK=8388608 cargo test

clippy: ## Run clippy linter
	cargo clippy --all-targets -- -D warnings

fmt: ## Format code
	cargo fmt

fmt-check: ## Check formatting without modifying
	cargo fmt --all -- --check

scripts-lint: ## Syntax-check shell scripts + shellcheck the customer-readiness suite
	@fail=0; \
	for f in $$(find scripts -name '*.sh'); do bash -n "$$f" || fail=1; done; \
	python3 -m py_compile scripts/lib/readiness-report.py || fail=1; \
	if command -v shellcheck >/dev/null 2>&1; then \
	  for f in scripts/customer-readiness.sh scripts/lib/test-helpers.sh scripts/test/*.sh; do \
	    shellcheck -S error "$$f" || fail=1; \
	  done; \
	  for f in scripts/install.sh scripts/reset-admin-password.sh scripts/lib/installer/*.sh scripts/tests/*.sh; do \
	    shellcheck -S warning -x -P SCRIPTDIR "$$f" || fail=1; \
	  done; \
	else echo "shellcheck not installed — ran bash -n only"; fi; \
	bash scripts/tests/reset-admin-password.test.sh >/dev/null || { echo "reset-admin-password tests failed (run: bash scripts/tests/reset-admin-password.test.sh)" >&2; fail=1; }; \
	bash scripts/tests/install.test.sh >/dev/null || { echo "installer tests failed (run: bash scripts/tests/install.test.sh)" >&2; fail=1; }; \
	bash scripts/tests/chart-gateway.test.sh >/dev/null || { echo "chart gateway tests failed (run: bash scripts/tests/chart-gateway.test.sh)" >&2; fail=1; }; \
	bash scripts/tests/chart-cloud.test.sh >/dev/null || { echo "chart cloud tests failed (run: bash scripts/tests/chart-cloud.test.sh)" >&2; fail=1; }; \
	bash scripts/tests/chart-kubeconfig.test.sh >/dev/null || { echo "chart kubeconfig tests failed (run: bash scripts/tests/chart-kubeconfig.test.sh)" >&2; fail=1; }; \
	if [ $$fail -eq 0 ]; then echo "scripts-lint: OK"; else echo "scripts-lint: FAILED" >&2; exit 1; fi

lint: fmt-check clippy scripts-lint ## Run all lints (format + clippy + scripts)

clean: ## Clean build artifacts
	cargo clean

install: ## Install to ~/.cargo/bin
	cargo install --path .

ci: fmt-check clippy scripts-lint test ## Run full CI pipeline locally

test-vm-e2e-remote: ## Run daily VM ops E2E against remote API (HOST=... PORT=30151)
	@test -n "$(HOST)" || (echo "Usage: make test-vm-e2e-remote HOST=<ip> [PORT=30151]" >&2; exit 1)
	./scripts/test-vm-daily-ops-remote.sh "$(HOST)" "$(if $(PORT),$(PORT),30151)"

helm-monitoring-validate: ## Validate veyron-monitoring Helm chart (template)
	helm dependency build charts/veyron-monitoring
	helm template veyron-monitoring-ci charts/veyron-monitoring -n monitoring >/dev/null
	@echo "helm template veyron-monitoring: OK"

helm-veyron-validate: ## Validate the veyron Helm chart (template)
	helm template veyron-ci charts/veyron -n veyron-system >/dev/null
	@echo "helm template veyron: OK"

docker: ## Build Docker image
	./scripts/build-deploy.sh docker

deploy: ## Deploy to Kubernetes
	./scripts/build-deploy.sh deploy

pipeline: ## Full pipeline: test -> build -> docker -> push -> deploy
	./scripts/build-deploy.sh all

config-show: build ## Show current configuration
	./target/debug/veyron config-show

config-init: build ## Create default config file
	./target/debug/veyron config-init

tui: build ## Launch TUI
	./target/debug/veyron tui --interactive

templates: build ## List available templates
	./target/debug/veyron templates

profiles: build ## List resource profiles
	./target/debug/veyron profiles --details

catalog-generate: build ## Export VMTemplate/VMProfile YAML from Rust templates
	./scripts/generate-catalog-crds.sh

catalog-check: catalog-generate ## Regenerate catalog; fail if operator/config/catalog drifts
	@if git diff --quiet operator/config/catalog; then \
	  echo "catalog-check: operator/config/catalog matches export"; \
	else \
	  echo "catalog-check: operator/config/catalog is out of date (run make catalog-generate and commit)" >&2; \
	  git diff --stat operator/config/catalog; \
	  exit 1; \
	fi

ci-all: ci ## Full CI
