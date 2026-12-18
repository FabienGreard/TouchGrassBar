{
  lib,
  stdenvNoCC,
  rustPlatform,
  bun,
  pkg-config,
  wrapGAppsHook3,
  copyDesktopItems,
  makeDesktopItem,
  openssl,
  webkitgtk_4_1,
  gtk3,
  libsoup_3,
  glib-networking,
  libayatana-appindicator,
  dbus,
  sqlite,
  wl-clipboard,
  xclip,
  xdg-utils,
  version,
  # The release builds connect to this deployment. Set both to null to build
  # an app with no Profile, sync or Doomerboard.
  convexUrl ? "https://next-pig-820.convex.cloud",
  convexSiteUrl ? "https://next-pig-820.convex.site",
}:

let
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../package.json
      ../bun.lock
      ../apps/desktop
      ../packages
    ];
  };

  # Bun resolves the workspace offline from this fixed-output derivation.
  # Install optional dependencies for all platforms so that one hash fits all
  # systems. Update the hash when bun.lock changes.
  nodeModules = stdenvNoCC.mkDerivation {
    pname = "touchgrassbar-node-modules";
    inherit version src;
    nativeBuildInputs = [ bun ];
    dontConfigure = true;
    buildPhase = ''
      runHook preBuild
      export HOME=$TMPDIR
      bun install \
        --frozen-lockfile \
        --ignore-scripts \
        --no-progress \
        --os='*' \
        --cpu='*' \
        --filter=@touchgrass/desktop
      runHook postBuild
    '';
    installPhase = ''
      runHook preInstall
      mkdir -p $out
      find . -type d -name node_modules -prune -exec cp -R --parents {} $out \;
      # Bun does not create the bin links in a stable way.
      find $out -type d -name .bin -prune -exec rm -rf {} +
      runHook postInstall
    '';
    dontFixup = true;
    outputHashMode = "recursive";
    outputHash = "sha256-Z9cAANNdHAY0FVeyziH0NoXK6vMjs2WtnW0vokPhVHM=";
  };
in
rustPlatform.buildRustPackage {
  pname = "touchgrassbar";
  inherit version src;

  cargoRoot = "apps/desktop/src-tauri";
  buildAndTestSubdir = "apps/desktop/src-tauri";
  cargoLock.lockFile = ../apps/desktop/src-tauri/Cargo.lock;
  cargoBuildFlags = [
    "--bin"
    "touchgrassbar"
  ];
  # Without this feature Tauri loads the development server.
  buildFeatures = [ "tauri/custom-protocol" ];

  nativeBuildInputs = [
    bun
    pkg-config
    wrapGAppsHook3
    copyDesktopItems
  ];
  buildInputs = [
    openssl
    webkitgtk_4_1
    gtk3
    libsoup_3
    glib-networking
    libayatana-appindicator
    dbus
    sqlite
  ];

  env = lib.optionalAttrs (convexUrl != null && convexSiteUrl != null) {
    CONVEX_URL = convexUrl;
    CONVEX_SITE_URL = convexSiteUrl;
  };

  postPatch = ''
    cp -R ${nodeModules}/. .
    chmod -R u+w .
  '';

  preBuild = ''
    export HOME=$TMPDIR
    (cd apps/desktop && bun --bun node_modules/vite/bin/vite.js build)
  '';

  # The native tests need a writable home, provider fixtures and a session bus.
  # CI runs them with cargo.
  doCheck = false;

  desktopItems = [
    (makeDesktopItem {
      name = "touchgrassbar";
      desktopName = "TouchGrassBar";
      comment = "Check your Codex and Claude limits";
      exec = "touchgrassbar";
      icon = "touchgrassbar";
      categories = [ "Development" ];
      startupWMClass = "touchgrassbar";
    })
  ];

  postInstall = ''
    install -Dm644 apps/desktop/src-tauri/icons/icon.png \
      $out/share/icons/hicolor/512x512/apps/touchgrassbar.png
  '';

  preFixup = ''
    gappsWrapperArgs+=(
      --prefix PATH : ${
        lib.makeBinPath [
          wl-clipboard
          xclip
          xdg-utils
        ]
      }
      --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath [ libayatana-appindicator ]}
    )
  '';

  meta = {
    description = "Check your Codex and Claude limits from the desktop status area";
    homepage = "https://touchgrassbar.com";
    license = lib.licenses.mit;
    mainProgram = "touchgrassbar";
    platforms = lib.platforms.linux;
  };
}
