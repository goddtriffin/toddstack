$(VERBOSE).SILENT:
.DEFAULT_GOAL := help

ifndef ADMIT
ADMIT := $(shell command -v admit >/dev/null 2>&1 && echo admit)
endif
export ADMIT

# mbx (https://github.com/jdx/mr-boxington) is a shared Cargo build cache: a new worktree reuses the crates other worktrees built.
# When its cargo shim is installed (`mbx setup`; it need not be on your PATH) recipes put it first on PATH; otherwise nothing
# changes. `target` then is a symlink. Bypass once: `MBX_SHIM= make test`. Before removing a worktree: `mbx clean <worktree>`
# (`cargo clean` only removes the link). Publish dry runs and Docker builds run plain cargo (NO_MBX), sub-makes included.
ifeq ($(origin MBX_SHIM),undefined)
MBX_SHIM := $(shell for d in "$$HOME/Library/Application Support/mbx/bin" "$${XDG_DATA_HOME:-$$HOME/.local/share}/mbx/bin"; do \
	[ -x "$$d/cargo" ] && { [ -x "$$(head -n 1 "$$d/mbx-target" 2>/dev/null)" ] || command -v mbx >/dev/null 2>&1; } && { echo "$$d"; break; }; done)
endif
# A parent make may already have put the shim on PATH ($(if): an empty shim would strip every colon).
PATH_PLAIN := $(if $(MBX_SHIM),$(subst $(MBX_SHIM):,,$(PATH)),$(PATH))
ifneq ($(MBX_SHIM),)
export PATH := $(MBX_SHIM):$(PATH)
endif
NO_MBX := publish_dry_run docker_build docker_push
$(NO_MBX): export PATH := $(PATH_PLAIN)
$(NO_MBX): export MBX_SHIM :=

.PHONY: help
help: # Prints out help
	@IFS=$$'\n' ; \
	help_lines=(`fgrep -h "##" $(MAKEFILE_LIST) | fgrep -v fgrep | sed -e 's/\\$$//' | sed -e 's/##/:/'`); \
	printf "%-30s %s\n" "target" "help" ; \
	printf "%-30s %s\n" "------" "----" ; \
	for help_line in $${help_lines[@]}; do \
			IFS=$$':' ; \
			help_split=($$help_line) ; \
			help_command=`echo $${help_split[0]} | sed -e 's/^ *//' -e 's/ *$$//'` ; \
			help_info=`echo $${help_split[2]} | sed -e 's/^ *//' -e 's/ *$$//'` ; \
			printf '\033[36m'; \
			printf "%-30s %s" $$help_command ; \
			printf '\033[0m'; \
			printf "%s\n" $$help_info; \
	done
	@echo

# Paths. The repo root holds one directory per language. The template web
# server is a whole site (crate + html/ + static/), so its directory is the
# site root the asset pipeline runs in: every pipeline command `cd`s there
# first, and every `rm` is relative to it, so a failed `cd` stops the recipe
# before anything is removed.
RUST := rust
TS := typescript
TWS := rust/template_web_server
# The TypeScript package, seen from inside $(TWS).
TS_FROM_TWS := ../../typescript

.PHONY: watch_sass
watch_sass: ## hot reloads Sass stylesheets
	cd $(TWS) && sass --watch --update --style=compressed --no-source-map --color --unicode static/scss:bin/static/stylesheet

.PHONY: gen_js
gen_js: # generates Javascript from Typescript
	# generate/clean bin scripts
	cd $(TWS) && rm -rf bin/static/script && mkdir -p bin/static/script

	# generate Javascript from Typescript. The bundler reads static/script/ and
	# writes bin/static/script/ relative to the working directory (the site
	# root); its own imports resolve through the TypeScript package's config.
	cd $(TWS) && deno run \
		--config $(TS_FROM_TWS)/deno.jsonc \
		--allow-read \
		--allow-write \
		--allow-env \
		--allow-net \
		--allow-run \
		$(TS_FROM_TWS)/webserver-base/bundle.ts

.PHONY: gen_css
gen_css: # generate CSS from SCSS
	# generate/clean bin stylesheets
	cd $(TWS) && rm -rf bin/static/stylesheet && mkdir -p bin/static/stylesheet

	# generate CSS from SCSS
	cd $(TWS) && sass --style=compressed --no-source-map --color --unicode static/scss:bin/static/stylesheet

.PHONY: gen_static
gen_static: # copies the non-generated static resources into bin
	# generate/clean bin
	cd $(TWS) && rm -rf bin/assets/ bin/html/ bin/static/file/ bin/static/image/ && rm -f bin/cache-buster.json
	cd $(TWS) && mkdir -p bin/static

	# copy over: html, files, images
	cd $(TWS) && cp -R html bin/html
	cd $(TWS) && { [ -d static/file ] && cp -R static/file bin/static/file || true; }
	cd $(TWS) && cp -R static/image bin/static/image

.PHONY: gen_static_assets
gen_static_assets: # derives the icon set, then hashes everything but the scripts
	# The server binary owns this: no shim binary, no per-project glue. It
	# generates favicon.ico / apple-touch-icon / icon-192 / icon-512 from
	# favicon.svg, hashes every non-script asset, and writes cache-buster.json
	# plus the TypeScript module the JS build inlines.
	cd $(TWS)/bin && WSB_ENVIRONMENT=local ./template-web-server gen-static-assets

	# The bundler reads the source tree, so the generated module has to exist
	# there too. Both copies are build output; neither is committed.
	cd $(TWS) && mkdir -p static/script/generated && cp bin/static/script/generated/cache-buster.ts static/script/generated/cache-buster.ts

.PHONY: gen_static_scripts
gen_static_scripts: # hashes the built JavaScript, once it exists
	cd $(TWS)/bin && WSB_ENVIRONMENT=local ./template-web-server gen-static-scripts

.PHONY: assets
assets: ## builds the template site into rust/template_web_server/bin/, which dev serves and the tests drive
	# Order matters. Icons and hashing must precede the JS build, because the
	# bundler inlines the manifest; the scripts are hashed after they exist.
	cd $(RUST) && $(ADMIT) cargo build --package template-web-server --bin template-web-server
	$(MAKE) gen_static
	$(MAKE) gen_css
	mkdir -p $(TWS)/bin && cp $(RUST)/target/debug/template-web-server $(TWS)/bin/
	$(MAKE) gen_static_assets
	$(MAKE) gen_js
	$(MAKE) gen_static_scripts

.PHONY: dev
dev: assets ## runs the template web server's development binary
	set -e; \
	PORT="$${PORT:-$$(cd $(TS) && deno run --allow-net --allow-run=lsof webserver-base/free-port.ts template-web-server)}"; \
	echo "==> http://127.0.0.1:$$PORT"; \
	cd $(TWS)/bin && \
		WSB_PORT="$$PORT" \
		WSB_ENVIRONMENT="local" \
		TWS_PROJECT="Template Web Server" \
		TWS_DESCRIPTION="Here is a description of the project." \
		TWS_BASE_URL="https://www.template-web-server.com" \
		./template-web-server

.PHONY: lint
lint: ## @factory lints and formats the codebase
	cd $(TS) && deno lint webserver-base/
	cd $(TS) && deno doc --lint webserver-base/
	cd $(TS) && deno fmt webserver-base/
	cd $(TS)/accounts && deno lint && deno doc --lint mod.ts && deno fmt
	cd $(RUST)/toddstack_frontend_engine/js && deno lint && deno fmt .

	cd $(RUST) && cargo fmt

.PHONY: test
test: assets ## @factory runs tests; the template's tests serve the bin/ that assets builds
	cd $(TS) && deno check webserver-base/
	# --allow-net: free-port's tests bind real sockets to verify port detection
	cd $(TS) && deno test --allow-net webserver-base/
	cd $(TS)/accounts && deno check mod.ts && deno fmt --check && deno test --allow-read
	cd $(RUST)/toddstack_frontend_engine/js && deno check *.ts && deno fmt --check .
	# the npm build of toddstack-accounts must compile and load on Node
	cd $(TS)/accounts && rm -rf dist && npx -y -p typescript@5.9.3 tsc -p tsconfig.npm.json \
		&& node -e 'import("./dist/mod.js").then((m) => { if (!m.Accounts) process.exit(1) })'

	cd $(RUST) && cargo fmt --check
	cd $(RUST) && $(ADMIT) cargo check --all-features
	# feature combinations a consumer can pick without pages (toddstack#16)
	cd $(RUST) && $(ADMIT) cargo check -p webserver-base --no-default-features --features webserver,templates
	cd $(RUST) && $(ADMIT) cargo check -p webserver-base --no-default-features --features webserver,preset
	cd $(RUST) && $(ADMIT) cargo clippy --workspace --all-targets --all-features -- -D warnings

	cd $(RUST) && $(ADMIT) cargo test --all-features
	# the wasm glue must build for the browser target
	cd $(RUST) && $(ADMIT) cargo build --package toddstack-frontend-engine --target wasm32-unknown-unknown --features wasm,example --example wasm_counter

.PHONY: fix
fix: ## fixes the codebase
	cd $(RUST) && $(ADMIT) cargo fix --all-features --allow-dirty --allow-staged
	cd $(RUST) && $(ADMIT) cargo clippy --workspace --all-targets --all-features --fix --allow-dirty --allow-staged

.PHONY: docs
docs: ## generates local documentation
	cd $(TS) && deno doc --html --name="webserver-base" ./webserver-base/

.PHONY: publish_dry_run
publish_dry_run: ## dry run of publishing libraries to crates.io and JSR
	echo "\033[1;35m[Packaging Rust]\033[0m"
	cd $(RUST) && $(ADMIT) cargo publish --package webserver-base --dry-run
	cd $(RUST) && cargo package --package webserver-base --list
	cd $(RUST) && $(ADMIT) cargo publish --package toddstack-frontend-engine --dry-run

	echo "\033[1;35m[Packaging Typescript]\033[0m"
	cd $(TS) && deno publish --dry-run --allow-dirty
	cd $(TS)/accounts && deno publish --dry-run --allow-dirty
	cd $(TS)/accounts && rm -rf dist && npx -y -p typescript@5.9.3 tsc -p tsconfig.npm.json && npm pack --dry-run

	echo "\033[1;35m[Finished Dry-Run Publish]\033[0m"

.PHONY: docker_build
docker_build: ## builds the template web server's Docker image (build context: the repo root)
	$(ADMIT) docker build \
		--platform linux/amd64 \
		--label repo=toddstack \
		--tag goddtriffin/template-web-server:latest \
		--file $(TWS)/Dockerfile \
		.
	docker image prune -f --filter label=repo=toddstack

.PHONY: docker_clean
docker_clean: ## removes this repo's containers, images and volumes (label repo=toddstack)
	cd $(TWS) && docker compose down --volumes
	docker image ls -q --filter label=repo=toddstack | sort -u | xargs -r docker image rm -f

.PHONY: docker_run
docker_run: ## runs Docker containers
	set -e; \
	HOST_PORT="$${HOST_PORT:-$$(cd $(TS) && deno run --allow-net --allow-run=lsof webserver-base/free-port.ts template-web-server)}"; \
	echo "==> http://127.0.0.1:$$HOST_PORT"; \
	cd $(TWS) && HOST_PORT="$$HOST_PORT" docker compose up -d

.PHONY: docker_stop
docker_stop: ## stops Docker containers
	cd $(TWS) && docker compose down

.PHONY: docker_logs
docker_logs: ## displays Docker logs
	cd $(TWS) && docker compose logs template_web_server -f

.PHONY: docker_mem_usage
docker_mem_usage: ## displays the memory usage of the currently running Docker containers
	docker stats template_web_server --no-stream --format "{{.Container}}: {{.MemUsage}}"

.PHONY: docker_push
docker_push: ## pushes Docker images to Docker Hub
	# tag
	docker tag goddtriffin/template-web-server:latest goddtriffin/scannable-codes-website:latest
	docker tag goddtriffin/template-web-server:latest goddtriffin/turnbased-website:latest
	docker tag goddtriffin/template-web-server:latest goddtriffin/scribble-jump-website:latest
	docker tag goddtriffin/template-web-server:latest goddtriffin/5dcheckers-server:latest
	docker tag goddtriffin/template-web-server:latest goddtriffin/5ddiplomacy-server:latest

	# push
	docker push goddtriffin/scannable-codes-website:latest
	docker push goddtriffin/turnbased-website:latest
	docker push goddtriffin/scribble-jump-website:latest
	docker push goddtriffin/5dcheckers-server:latest
	docker push goddtriffin/5ddiplomacy-server:latest
