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
    pkgs.opencv4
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
  }
  // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
    OPENCV_CLANG_ARGS = builtins.concatStringsSep " " [
      "-isystem ${pkgs.llvmPackages.libclang.lib}/lib/clang/${lib.versions.major pkgs.llvmPackages.libclang.version}/include"
      "-isystem ${pkgs.stdenv.cc.cc}/include/c++/${pkgs.stdenv.cc.cc.version}"
      "-isystem ${pkgs.stdenv.cc.cc}/include/c++/${pkgs.stdenv.cc.cc.version}/${pkgs.stdenv.hostPlatform.config}"
      "-isystem ${pkgs.glibc.dev}/include"
    ];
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
