BLOOD ?= $(HOME)/.local/bin/blood
UNAME := $(shell uname -s)
.PHONY: all check test bench clean adapters package verify

ifeq ($(UNAME),Darwin)
export MACOSX_DEPLOYMENT_TARGET = 14.0
all:
	mkdir -p build
	$(BLOOD) build cli.main --release -o build/bnk
	$(BLOOD) build kit.cabi --release --emit cdylib --emit-header build/bnk.h -o build/libbnk.dylib
check:
	$(BLOOD) check
	$(BLOOD) lint
test: adapters check
	clang -fobjc-arc -Wall -Wextra -Werror tests/background.m -framework AppKit -framework CoreGraphics -o build/background
	BLOOD_NO_VERDICT_CACHE=1 $(BLOOD) test --release --all-reaching
	python3 tests/integration.py
bench: all
	BLOOD="$(BLOOD)" python3 bench/run.py
clean:
	rm -rf build

RUSTC ?= $(HOME)/.cargo/bin/rustc
NODE_INCLUDE ?= $(shell node -p 'require("path").resolve(process.execPath,"../../include/node")')
LINK = -Ibuild -Lbuild -lbnk -Wl,-rpath,@loader_path
adapters: all
	clang -Wall -Wextra -Werror tests/abi.c $(LINK) -o build/abi
	clang -Wall -Wextra -Werror -bundle -undefined dynamic_lookup -I$(NODE_INCLUDE) examples/node.c $(LINK) -o build/bnk.node
	cp sdk/node/index.mjs build/index.mjs
	$(RUSTC) --edition 2021 -Dwarnings examples/embed.rs -L build -C link-arg=-Wl,-rpath,@loader_path -o build/embed
else
all:
	mkdir -p build
	$(BLOOD) build cli.main --release -o build/bnk
	$(BLOOD) build kit.cabi --release --emit cdylib --emit-header build/bnk.h -o build/libbnk.so
check:
	$(BLOOD) check
	$(BLOOD) lint
test: adapters check
	BLOOD_NO_VERDICT_CACHE=1 $(BLOOD) test --release --all-reaching
	python3 tests/integration.py
bench: all
	BLOOD="$(BLOOD)" python3 bench/run.py
clean:
	rm -rf build

RUSTC ?= $(HOME)/.cargo/bin/rustc
NODE_INCLUDE ?= $(shell node -p 'require("path").resolve(process.execPath,"../../include/node")')
LINK = -Ibuild -Lbuild -lbnk -Wl,-rpath,'$$ORIGIN'
adapters: all
	clang -Wall -Wextra -Werror tests/abi.c $(LINK) -o build/abi
	clang -Wall -Wextra -Werror -shared -fPIC -I$(NODE_INCLUDE) examples/node.c $(LINK) -o build/bnk.node
	cp sdk/node/index.mjs build/index.mjs
	$(RUSTC) --edition 2021 -Dwarnings examples/embed.rs -L build -C 'link-arg=-Wl,-rpath,$$ORIGIN' -o build/embed
	cp tests/background.py build/background
	chmod +x build/background
endif

package: adapters
	BLOOD="$(BLOOD)" python3 sdk/package.py
verify: test package
