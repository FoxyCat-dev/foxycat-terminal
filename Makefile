PREFIX ?= /usr
BINDIR ?= $(PREFIX)/bin
DESTDIR ?=
CARGO ?= cargo

.PHONY: all build test install install-binary uninstall

all: build

build:
	$(CARGO) build --release

test:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --all-targets -- -D warnings
	$(CARGO) test

install-binary:
	install -Dm755 target/release/foxycat-terminal $(DESTDIR)$(BINDIR)/foxycat-terminal

install: build install-binary

uninstall:
	rm -f $(DESTDIR)$(BINDIR)/foxycat-terminal
