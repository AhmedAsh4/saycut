#!/usr/bin/env bash
# Builds the FFmpeg that Saycut ships: LGPL, only the parts a video editor needs, as shared libraries.
#
#   scripts/ffmpeg.sh <source folder> <where to install>
#
# On Windows, run it in the UCRT64 shell of MSYS2 with these packages (each as mingw-w64-ucrt-x86_64-<name>):
#   gcc nasm pkgconf dav1d lame mpg123 amf-headers ffnvcodec-headers libvpl
# and `make` and `diffutils`. Everything outside FFmpeg is linked in, so there are no other DLLs to ship.
set -euo pipefail
source=$(cd "$1" && pwd)
mkdir -p "$2"
to=$(cd "$2" && pwd)

# What people's phones, cameras, screen recorders and downloads contain. Old and rare game formats are left out:
# they are most of the size, and most of the bugs that a hostile file could reach.
video=h264,hevc,av1,libdav1d,vp8,vp9,vvc,mpeg1video,mpeg2video,mpeg4,msmpeg4v1,msmpeg4v2,msmpeg4v3,h263,h263p,h263i,flv,vp6,vp6a,vp6f,theora,wmv1,wmv2,wmv3,wmv3image,vc1,vc1image,mss1,mss2,mjpeg,mjpegb,prores,prores_raw,dnxhd,cfhd,dvvideo,gif,png,rawvideo,qtrle,svq1,svq3,cinepak,indeo5,ffv1,huffyuv,ffvhuff,utvideo,magicyuv,lagarith,tscc,tscc2,cscd,zmbv,rpza,v210,v210x,v308,v408,v410,r210,yuv4,hap,rv30,rv40
sound=aac,aac_latm,ac3,eac3,dca,truehd,mlp,mp1float,mp2float,mp3float,opus,vorbis,flac,alac,wavpack,wmav1,wmav2,wmapro,wmalossless,wmavoice,amrnb,amrwb,cook,speex,nellymoser,gsm,gsm_ms,qdm2,qdmc,pcm_alaw,pcm_bluray,pcm_dvd,pcm_f16le,pcm_f24le,pcm_f32be,pcm_f32le,pcm_f64be,pcm_f64le,pcm_mulaw,pcm_s16be,pcm_s16be_planar,pcm_s16le,pcm_s16le_planar,pcm_s24be,pcm_s24le,pcm_s24le_planar,pcm_s32be,pcm_s32le,pcm_s32le_planar,pcm_s8,pcm_s8_planar,pcm_u8,pcm_u16le,pcm_u24le,pcm_u32le,adpcm_ima_qt,adpcm_ima_wav,adpcm_ms,adpcm_swf,adpcm_g722,adpcm_g726
files=mov,matroska,avi,mpegts,mpegps,mpegvideo,asf,flv,live_flv,ogg,mxf,gif,h264,hevc,av1,obu,ivf,m4v,mjpeg,dv,rm,nut,wtv
parsers=h264,hevc,vvc,av1,vp8,vp9,vp3,mpegvideo,mpeg4video,h263,vc1,mjpeg,gif,png,dnxhd,aac,aac_latm,ac3,dca,mlp,mpegaudio,opus,vorbis,flac,cook,amr,dvd_nav
encoders=aac,libmp3lame,gif,mjpeg
card=
case "$(uname -s)" in
  MINGW* | MSYS*)
    encoders+=,h264_amf,h264_nvenc,h264_qsv,h264_mf
    for codec in h264 hevc vp9 av1 mpeg2 vc1 wmv3; do
      card+=" --enable-hwaccel=${codec}_d3d11va --enable-hwaccel=${codec}_d3d11va2"
    done
    card+=" --enable-d3d11va --enable-mediafoundation --enable-amf --enable-ffnvcodec --enable-nvenc --enable-libvpl"
    # Our own copy of everything, the compiler's helpers included.
    card+=" --extra-ldflags=-static --extra-libs=-Wl,--start-group,-lmpg123,-lshlwapi,-lstdc++,--end-group"
    ;;
esac

build=$(mktemp -d)
trap 'rm -rf "$build"' EXIT
cd "$build"
# shellcheck disable=SC2086
"$source/configure" \
  --prefix="$to" \
  --enable-shared --disable-static \
  --disable-everything --disable-autodetect \
  --disable-programs --disable-doc --disable-debug --disable-network --disable-avdevice \
  --pkg-config-flags=--static \
  --enable-zlib --enable-libdav1d --enable-libmp3lame \
  --enable-decoder="$video" --enable-decoder="$sound" \
  --enable-demuxer="$files" --enable-parser="$parsers" \
  --enable-encoder="$encoders" --enable-muxer=mp4,gif,mp3 \
  --enable-bsf=h264_mp4toannexb,hevc_mp4toannexb,vvc_mp4toannexb,extract_extradata,aac_adtstoasc,av1_frame_merge,vp9_superframe,vp9_superframe_split,mpeg4_unpack_bframes \
  --enable-filter=buffer,buffersink,scale,format,palettegen,paletteuse \
  --enable-protocol=file \
  $card ${FFMPEG_EXTRA:-} || { tail -40 ffbuild/config.log; exit 1; }
make -j"$(getconf _NPROCESSORS_ONLN)"
make install
# What it was made of, for the notices that ship with it.
cp "$source/COPYING.LGPLv2.1" "$to/"
cp "$source/RELEASE" "$to/version.txt"
mkdir -p "$to/parts"
if [ -n "${MINGW_PREFIX:-}" ]; then
  for part in dav1d lame mpg123 libvpl amf-headers ffnvcodec-headers zlib gcc-libs winpthreads winpthreads-git; do
    if [ -d "$MINGW_PREFIX/share/licenses/$part" ]; then cp -r "$MINGW_PREFIX/share/licenses/$part" "$to/parts/"; fi
  done
  ls "$MINGW_PREFIX/share/licenses" "$to/parts"
fi
grep '^#define FFMPEG_CONFIGURATION' config.h > "$to/configuration.txt"
