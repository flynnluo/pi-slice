export PATH := $(HOME)/.local/node/bin:$(HOME)/.local/bin:$(PATH)

AGY_PLUGIN_DIR ?= $(HOME)/.gemini/config/plugins/pi-slice

.PHONY: web build check install clean

web:
	npm run build:web

build: web
	cargo build --release

check:
	@node -e '\
	  const fs = require("fs"); \
	  const cargo = (fs.readFileSync("Cargo.toml", "utf8").match(/^version\s*=\s*"([^"]+)"/m) || [])[1]; \
	  const plugin = JSON.parse(fs.readFileSync("plugin/plugin.json", "utf8")).version; \
	  const web = JSON.parse(fs.readFileSync("web/package.json", "utf8")).version; \
	  const root = JSON.parse(fs.readFileSync("package.json", "utf8")).version; \
	  if (!cargo || cargo !== plugin || cargo !== web || cargo !== root) { \
	    console.error("Version mismatch:", { cargo, plugin, web, root }); \
	    process.exit(1); \
	  } \
	  console.log("Version sync OK:", cargo); \
	'
	@if [ -f src/peer/peer_bridge.mjs ]; then node --check src/peer/peer_bridge.mjs; fi
	@if [ -f src/auth/auth_bridge.mjs ]; then node --check src/auth/auth_bridge.mjs; fi
	npm run typecheck
	$(MAKE) web
	cargo test --all-targets

install: build
	@mkdir -p "$(AGY_PLUGIN_DIR)/bin" \
	          "$(AGY_PLUGIN_DIR)/assets" \
	          "$(AGY_PLUGIN_DIR)/rules" \
	          "$(AGY_PLUGIN_DIR)/skills/pi"
	@cp target/release/pi-slice "$(AGY_PLUGIN_DIR)/bin/pi-slice.tmp"
	@chmod 0755 "$(AGY_PLUGIN_DIR)/bin/pi-slice.tmp"
	@mv -f "$(AGY_PLUGIN_DIR)/bin/pi-slice.tmp" "$(AGY_PLUGIN_DIR)/bin/pi-slice"
	@cp plugin/plugin.json "$(AGY_PLUGIN_DIR)/plugin.json"
	@cp LICENSE "$(AGY_PLUGIN_DIR)/LICENSE"
	@cp README.md "$(AGY_PLUGIN_DIR)/README.md"
	@cp plugin/mcp_config.json "$(AGY_PLUGIN_DIR)/mcp_config.json"
	@cp plugin/hooks.json "$(AGY_PLUGIN_DIR)/hooks.json"
	@cp plugin/assets/logo.svg "$(AGY_PLUGIN_DIR)/assets/logo.svg"
	@cp plugin/rules/AGENTS.md "$(AGY_PLUGIN_DIR)/rules/AGENTS.md"
	@cp plugin/skills/pi/SKILL.md "$(AGY_PLUGIN_DIR)/skills/pi/SKILL.md"
	@echo "Installed pi-slice to $(AGY_PLUGIN_DIR)"
	@if [ -n "$$ANTIGRAVITY_LS_ADDRESS" ] && [ -n "$$ANTIGRAVITY_CSRF_TOKEN" ]; then \
	  curl -4 -sf -H "Content-Type: application/json" \
	    -H "x-codeium-csrf-token: $$ANTIGRAVITY_CSRF_TOKEN" \
	    -d '{"serverName":"pi-slice_app"}' \
	    "http://$$ANTIGRAVITY_LS_ADDRESS/exa.language_server_pb.LanguageServerService/RefreshMcpServers" >/dev/null && \
	    echo "Refreshed MCP server pi-slice_app" || \
	    echo "Warning: RefreshMcpServers failed (reload pi-slice_app in MCP Servers settings)"; \
	fi

clean:
	rm -rf dist target
