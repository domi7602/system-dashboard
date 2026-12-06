# Maintainer: Dominik <domi7602@users.noreply.github.com>
pkgname=system-dashboard-git
pkgver=0.2.0
pkgrel=1
pkgdesc="GPU-beschleunigtes Live-Dashboard für Linux (Rust, egui)"
arch=('x86_64')
url="https://github.com/domi7602/system-dashboard"
license=('MIT')
depends=()
optdepends=(
  'nvidia-utils: NVIDIA-GPU-Werte über nvidia-smi'
  'pciutils: GPU-Erkennung über lspci'
  'mesa-utils: glxinfo-Fallback unter XWayland'
  'ttf-dejavu: DejaVu-Schrift'
  'tk: Python-Variante (system_dashboard.py)'
)
makedepends=('git' 'rust' 'pkgconf' 'libx11' 'libxcursor' 'libxrandr' 'libxi' 'libxkbcommon' 'wayland' 'mesa')
provides=('system-dashboard')
conflicts=('system-dashboard')
source=("$pkgname::git+$url.git")
sha256sums=('SKIP')

pkgver() {
  cd "$pkgname"
  printf 'r%s.%s' "$(git rev-list --count HEAD)" "$(git rev-parse --short HEAD)"
}

build() {
  cd "$pkgname"
  export CARGO_TARGET_DIR="$srcdir/target"
  cargo build --locked --release
}

package() {
  cd "$pkgname"
  install -Dm755 "$srcdir/target/release/system-dashboard" "$pkgdir/usr/bin/system-dashboard"
  install -Dm644 system-dashboard.desktop "$pkgdir/usr/share/applications/system-dashboard.desktop"
  install -Dm644 assets/icon.png "$pkgdir/usr/share/icons/hicolor/256x256/apps/system-dashboard.png"
}