{ pkgs }:
let
  inherit (pkgs) lib;
  nativeInputs = [
    pkgs.pkg-config
    pkgs.protobuf
    pkgs.cmake
    pkgs.llvmPackages.libclang
    pkgs.makeWrapper
  ];
  nativeLibraries = [
    pkgs.openssl
  ]
  ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux [
    pkgs.udev
    pkgs.dbus
    pkgs.libxkbcommon
    pkgs.libxcb
    pkgs.fontconfig
  ];
  runtimeLibraries =
    nativeLibraries
    ++ [
      pkgs.stdenv.cc.cc.lib
      pkgs.zlib
    ]
    ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux [
      pkgs.wayland
      pkgs.vulkan-loader
      pkgs.libglvnd
      pkgs.libx11
      pkgs.libxcursor
      pkgs.libxi
      pkgs.libxrandr
    ];
  nativeEnvironment = {
    PROTOC = "${pkgs.protobuf}/bin/protoc";
    LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
    LIBRARY_PATH = lib.makeLibraryPath runtimeLibraries;
    LD_LIBRARY_PATH =
      lib.makeLibraryPath runtimeLibraries
      + lib.optionalString pkgs.stdenv.hostPlatform.isLinux ":/run/opengl-driver/lib";
  };
in
{
  inherit
    nativeInputs
    nativeLibraries
    runtimeLibraries
    nativeEnvironment
    ;
}
