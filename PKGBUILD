# Maintainer: Aditya <adityapadhi233@gmail.com>
pkgname=loom
pkgver=0.1.5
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
sha256sums=('ebaf300d57bc5d4df98d00064b8fa924af584a3c0c8af871d210b8ae84a938dd')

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
