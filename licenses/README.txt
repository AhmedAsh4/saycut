What is in this download, and on what terms
===========================================

Saycut itself
  MIT. See Saycut-LICENSE.txt.

FFmpeg (avcodec, avfilter, avformat, avutil, swresample and swscale .dll)
  This software uses libraries from the FFmpeg project under the LGPLv2.1.
  See FFmpeg-LGPLv2.1.txt. They are unmodified, built from the source of
  release @FFMPEG@ at https://github.com/FFmpeg/FFmpeg with the settings in
  FFmpeg-configuration.txt, and no GPL or non-free parts. You may replace
  them: put your own build of the same version next to saycut.exe.
  FFmpeg is a trademark of Fabrice Bellard, originator of the FFmpeg project.

  Linked into avcodec:
    dav1d         BSD 2-Clause      https://code.videolan.org/videolan/dav1d
    LAME          LGPLv2            https://lame.sourceforge.io
    mpg123        LGPLv2.1          https://mpg123.de
    libvpl        MIT               https://github.com/intel/libvpl
    AMF headers   MIT               https://github.com/GPUOpen-LibrariesAndSDKs/AMF
    NVENC headers MIT               https://github.com/FFmpeg/nv-codec-headers
    zlib          zlib              https://zlib.net
    GCC runtime   GPLv3 with the GCC Runtime Library Exception, and winpthreads, MIT
  Their full texts are in the FFmpeg-parts folder. LAME's is LAME-LGPLv2.txt, and mpg123 has the same one as FFmpeg.

llama.cpp (llama and ggml .dll)
  MIT. See Rust-and-llama.cpp-notices.txt.

The language model (saycut-270m-*.gguf)
  Not in this download: the installer gets the version you choose from
  huggingface.co/ahmedashraaff/saycut-270m.
  Gemma is provided under and subject to the Gemma Terms of Use found at
  ai.google.dev/gemma/terms. See Gemma-NOTICE.txt, Gemma-Terms-of-Use.txt
  and Gemma-Prohibited-Use-Policy.txt.
  It is a modified version: FunctionGemma 270M, trained further to turn requests
  into video edits, then quantized.

Inter, the typeface
  SIL Open Font License 1.1. See Inter-LICENSE.txt.

Rust libraries
  See Rust-and-llama.cpp-notices.txt.

Microsoft Visual C++ runtime (vcruntime140*.dll, msvcp140*.dll, vcomp140.dll)
  Redistributed as the Visual Studio licence terms allow.
