# Cheap Skydive — installation entry points.
#
#   make install PREFIX=$HOME/.local     # user install (no sudo)
#   make install                         # system install to /usr/local (sudo make install)
#   make deb                             # build dist/cheap-skydive_<version>_<arch>.deb
#   sudo apt install ./dist/*.deb        # install the .deb
#   make uninstall PREFIX=$HOME/.local

PREFIX  ?= /usr/local
DESTDIR ?=
CARGO   ?= cargo
APP      = app/target/release/cheap-skydive
VERSION := $(shell sed -n 's/^version = "\([^"]*\)".*/\1/p' app/Cargo.toml | head -n1)

ICONS   := 16 24 32 48 64 128 256 512

.PHONY: all release install uninstall deb clean
all: release

release:
	$(CARGO) build --release --manifest-path app/Cargo.toml

$(APP): release

install: $(APP)
	install -Dm755 $(APP) $(DESTDIR)$(PREFIX)/bin/cheap-skydive
	install -Dm644 packaging/com.github.yunusemreayhan.cheap-skydive.desktop \
		$(DESTDIR)$(PREFIX)/share/applications/com.github.yunusemreayhan.cheap-skydive.desktop
	install -Dm644 packaging/com.github.yunusemreayhan.cheap-skydive.metainfo.xml \
		$(DESTDIR)$(PREFIX)/share/metainfo/com.github.yunusemreayhan.cheap-skydive.metainfo.xml
	for s in $(ICONS); do \
		install -Dm644 packaging/icons/hicolor/$$s"x"$$s/apps/com.github.yunusemreayhan.cheap-skydive.png \
			$(DESTDIR)$(PREFIX)/share/icons/hicolor/$$s"x"$$s/apps/com.github.yunusemreayhan.cheap-skydive.png; \
	done
	install -Dm644 packaging/icons/hicolor/scalable/apps/com.github.yunusemreayhan.cheap-skydive.svg \
		$(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/com.github.yunusemreayhan.cheap-skydive.svg
	install -Dm644 app/helpers/shot.py \
		$(DESTDIR)$(PREFIX)/share/cheap-skydive/helpers/shot.py
	mkdir -p $(DESTDIR)$(PREFIX)/share/man/man1
	chmod 755 $(DESTDIR)$(PREFIX)/share/man $(DESTDIR)$(PREFIX)/share/man/man1
	gzip -9n -c packaging/cheap-skydive.1 > $(DESTDIR)$(PREFIX)/share/man/man1/cheap-skydive.1.gz
	chmod 644 $(DESTDIR)$(PREFIX)/share/man/man1/cheap-skydive.1.gz
	install -Dm644 README.md $(DESTDIR)$(PREFIX)/share/doc/cheap-skydive/README.md
	mkdir -p $(DESTDIR)$(PREFIX)/share/doc/cheap-skydive
	chmod 755 $(DESTDIR)$(PREFIX)/share/doc/cheap-skydive
	gzip -9n -c packaging/changelog > $(DESTDIR)$(PREFIX)/share/doc/cheap-skydive/changelog.gz
	chmod 644 $(DESTDIR)$(PREFIX)/share/doc/cheap-skydive/changelog.gz
	install -Dm644 packaging/copyright $(DESTDIR)$(PREFIX)/share/doc/cheap-skydive/copyright
	install -Dm644 LICENSE $(DESTDIR)$(PREFIX)/share/doc/cheap-skydive/LICENSE

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/cheap-skydive
	rm -f $(DESTDIR)$(PREFIX)/share/applications/com.github.yunusemreayhan.cheap-skydive.desktop
	rm -f $(DESTDIR)$(PREFIX)/share/metainfo/com.github.yunusemreayhan.cheap-skydive.metainfo.xml
	for s in $(ICONS); do \
		rm -f $(DESTDIR)$(PREFIX)/share/icons/hicolor/$$s"x"$$s/apps/com.github.yunusemreayhan.cheap-skydive.png; \
	done
	rm -f $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/com.github.yunusemreayhan.cheap-skydive.svg
	rm -rf $(DESTDIR)$(PREFIX)/share/cheap-skydive
	rm -rf $(DESTDIR)$(PREFIX)/share/doc/cheap-skydive
	rm -f $(DESTDIR)$(PREFIX)/share/man/man1/cheap-skydive.1 $(DESTDIR)$(PREFIX)/share/man/man1/cheap-skydive.1.gz

deb:
	./packaging/build-deb.sh

clean:
	$(CARGO) clean --manifest-path app/Cargo.toml
