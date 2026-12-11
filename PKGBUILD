# Maintainer: Aditya <adityapadhi233@gmail.com>
pkgname=loom
pkgver=0.1.3
pkgrel=1
pkgdesc="Loom - a lightweight, fast, native Unix terminal code editor inspired by Fresh"
arch=('x86_64')
url="https://github.com/Aditya-233/Loom"
license=('MIT')
depends=('gcc-libs')
makedepends=('cargo')
# Arch's makepkg LTO flags (-flto=auto) break the C objects compiled by the
# cc crate (tree-sitter parsers) when Rust links with ThinLTO/lld.
# !debug: no -debug split package (the Cargo release profile already strips).
options=('!lto' '!debug')
source=("${pkgname}-${pkgver}.tar.gz::https://github.com/Aditya-233/Loom/archive/refs/tags/v${pkgver}.tar.gz")
sha256sums=('321f42be03be413d460b4daef1253f438553beb4dc37eab226af9962b118637f')

build() {
	cd "Loom-${pkgver}"
	export CARGO_HOME="${srcdir}/.cargo"
	cargo build --release --locked
}

package() {
	cd "Loom-${pkgver}"
	install -Dm755 "target/release/${pkgname}" "${pkgdir}/usr/bin/${pkgname}"
	install -Dm644 README.md "${pkgdir}/usr/share/doc/${pkgname}/README.md"
	install -Dm644 LICENSE "${pkgdir}/usr/share/licenses/${pkgname}/LICENSE"
}
