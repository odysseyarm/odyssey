{
  description = "Odyssey development environments and Cargo builds";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/a7868a727837f3c09cee2ce0ca671c76b1589fed";
    rust-overlay = {
      url = "github:oxalica/rust-overlay/2218bb2a9ebb59adb5280d7be8e67ac792d26a01";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    crane.url = "github:ipetkov/crane/5b11710bb76ad7a97764dc630775a89d34d8c019";
    drowse = {
      url = "github:figsoda/drowse/7cb3e3da1fcbcb927f1458b667291e04a5e76be6";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    flake-compat = {
      url = "github:NixOS/flake-compat/5edf11c44bc78a0d334f6334cdaf7d60d732daab";
      flake = false;
    };
    treefmt-nix = {
      url = "github:numtide/treefmt-nix/0d6d739a833ba9a9c93034862e4a7b061a062a1c";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    odyssey-cv = {
      url = "git+ssh://git@github.com/odysseyarm/odyssey-cv.git?ref=fix/screen-handoff&rev=ec9878430ce97784da9281d625f68c260eb16110";
      flake = false;
    };
  };

  outputs =
    inputs@{
      self,
      nixpkgs,
      rust-overlay,
      ...
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      treefmt = forAllSystems (
        system: inputs.treefmt-nix.lib.evalModule projects.${system}.pkgs ./treefmt.nix
      );
      projects = forAllSystems (
        system:
        import ./nix {
          inherit inputs system;
          src = self;
        }
      );
    in
    {
      devShells = forAllSystems (system: projects.${system}.devShells);
      packages = forAllSystems (system: projects.${system}.packages);
      checks = forAllSystems (
        system:
        projects.${system}.checks
        // {
          format = treefmt.${system}.config.build.check self;
        }
      );
      legacyPackages = forAllSystems (system: {
        inherit (projects.${system}) publicCache;
      });
      formatter = forAllSystems (system: treefmt.${system}.config.build.wrapper);
    };
}
