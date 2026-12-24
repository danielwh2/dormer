BLOOD ?= $(HOME)/.local/bin/blood
CARGO ?= $(HOME)/.cargo/bin/cargo
export MACOSX_DEPLOYMENT_TARGET = 14.0
.PHONY: all check test bench clean kernel test-scene
all: kernel
	mkdir -p build
	$(BLOOD) build cli.main --release -o build/bnk
	$(BLOOD) build kit.cabi --release --emit cdylib --emit-header build/bnk.h -o build/libbnk.dylib
kernel:
	$(CARGO) build --manifest-path engine/Cargo.toml --release --locked -p scene-ffi -j2
check:
	$(BLOOD) check
	$(BLOOD) lint
test-scene: adapters check
	$(CARGO) test --manifest-path engine/Cargo.toml --locked --workspace -j2
	BLOOD_NO_VERDICT_CACHE=1 $(BLOOD) test --release --all-reaching
	build/abi
test: test-scene
	clang -fobjc-arc -Wall -Wextra -Werror tests/background.m -framework AppKit -framework CoreGraphics -o build/background
	python3 tests/integration.py
bench: all
	BLOOD="$(BLOOD)" python3 bench/run.py
clean:
	rm -rf build

RUSTC ?= $(HOME)/.cargo/bin/rustc
NODE_INCLUDE ?= $(shell node -p 'require("path").resolve(process.execPath,"../../include/node")')
LINK = -Ibuild -Lbuild -lbnk -Wl,-rpath,@loader_path
.PHONY: adapters package verify
package: adapters
	BLOOD="$(BLOOD)" python3 sdk/package.py
verify: test package

adapters: all
	clang -Wall -Wextra -Werror tests/abi.c $(LINK) -o build/abi
	clang -Wall -Wextra -Werror -bundle -undefined dynamic_lookup -I$(NODE_INCLUDE) examples/node.c $(LINK) -o build/bnk.node
	cp sdk/node/index.mjs build/index.mjs
	$(RUSTC) --edition 2021 -Dwarnings examples/embed.rs -L build -C link-arg=-Wl,-rpath,@loader_path -o build/embed
