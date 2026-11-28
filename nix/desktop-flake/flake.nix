{
  description = "Odyssey desktop binary channels";

  nixConfig = {
    extra-substituters = [ "https://cache.odysseyarm.com" ];
    extra-trusted-public-keys = [ "odysseyarm-1:pQObqsDwZYUoo1CsL/NGvRPF+aAfKtDyZALe7CVyuI0=" ];
  };

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/a7868a727837f3c09cee2ce0ca671c76b1589fed";

  outputs =
    { nixpkgs, ... }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs {
        inherit system;
        config.allowUnfree = true;
      };
      channels = builtins.fromJSON (builtins.readFile ./channels.json);
      package =
        _channel: record:
        let
          pname = "odyssey-desktop";
          inherit (record) version;
          src = pkgs.fetchurl { inherit (record) url hash; };
          contents = pkgs.appimageTools.extractType2 { inherit pname version src; };
        in
        pkgs.appimageTools.wrapType2 {
          inherit pname version src;
          meta.license = pkgs.lib.licenses.unfree;
          extraInstallCommands = ''
            install -Dm644 ${contents}/odyssey-desktop.desktop \
              $out/share/applications/odyssey-desktop.desktop
            cp -r ${contents}/usr/share/icons $out/share/
          '';
        };
      packages = builtins.mapAttrs package channels;
    in
    {
      packages.${system} =
        packages // (if builtins.hasAttr "stable" packages then { default = packages.stable; } else { });
    };
}
