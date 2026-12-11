{
  description = "Oxilift, a native Linux AppImage manager";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";

  outputs = { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      manifest = builtins.fromTOML (builtins.readFile ./Cargo.toml);
      oxilift = pkgs.rustPlatform.buildRustPackage {
        pname = "oxilift";
        inherit (manifest.workspace.package) version;
        src = pkgs.lib.cleanSource self;
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [ "-p" "oxilift-gtk" ];
        cargoTestFlags = [ "-p" "oxilift-gtk" ];
        nativeBuildInputs = with pkgs; [ gettext pkg-config wrapGAppsHook4 ];
        buildInputs = with pkgs; [ gtk4 libadwaita ];
        OXILIFT_DWARFS_TOOLS = "${pkgs.dwarfs}/bin";

        postInstall = ''
          sh build-aux/install-data.sh "$out" "$out/share"
          install -Dm644 LICENSE "$out/share/licenses/oxilift/LICENSE"
          gappsWrapperArgs+=(--set-default OXILIFT_DWARFS_TOOLS "${pkgs.dwarfs}/bin")
        '';

        meta = {
          description = "Native Linux AppImage manager";
          homepage = manifest.workspace.package.repository;
          license = pkgs.lib.licenses.gpl3Plus;
          mainProgram = "oxilift";
          platforms = [ system ];
        };
      };
    in
    {
      packages.${system} = { inherit oxilift; default = oxilift; };
    };
}
