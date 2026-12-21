project('dragonstash', version: '0.1.0', license: 'GPL-3.0-or-later', meson_version: '>= 0.60')

cargo = find_program('cargo')
manifest = meson.project_source_root() / 'Cargo.toml'
target_dir = meson.project_build_root() / 'cargo'
release = get_option('buildtype') in ['release', 'minsize', 'debugoptimized']
profile = release ? 'release' : 'debug'
cargo_args = ['--locked', '--manifest-path', manifest, '--target-dir', target_dir]
if release
  cargo_args += ['--release']
endif

# Cargo tracks Rust modules, migrations and Blueprint inputs across builds.
custom_target('dragonstash',
  output: 'dragonstash',
  command: [
    find_program('sh'), '-ec',
    'binary=$1; dest=$2; shift 2; "$@" && cp "$binary" "$dest.new" && mv "$dest.new" "$dest"',
    'build-dragonstash', target_dir / profile / 'dragonstash', '@OUTPUT@',
    cargo, 'build', '--bin', 'dragonstash', cargo_args,
  ],
  build_always_stale: true,
  build_by_default: true,
  install: true,
  install_dir: get_option('bindir'),
  install_mode: 'rwxr-xr-x',
)

app_id = 'io.github.dragonstash.DragonStash'
datadir = get_option('datadir')
install_data('data' / app_id + '.desktop', install_dir: datadir / 'applications')
install_data('data' / app_id + '.metainfo.xml', install_dir: datadir / 'metainfo')
install_data('data/branding/icons/app-512.png',
  rename: app_id + '.png', install_dir: datadir / 'icons/hicolor/512x512/apps')

test('cargo', cargo, args: ['test'] + cargo_args, timeout: 600)
