# P2 候選建置明細

2026-12-15，Windows x64 MSVC。每組列出鎖定檔 SHA-256、測例主文件 XML SHA-256、RustSec 通報及完整鎖定套件。括號內為 Windows 啟用的功能和套件授權，星號標示有建置腳本的套件。僅在其他目標解析的套件標為「目標外」。D 與 E 共用相依組合。

## A

- Cargo.lock `6810a1cf314bace157b4255e48b9befc4b64c886ed660bda7176a32d55f79d6a`
- word/document.xml `6153b3c745fcb8d2c6cfadd241028cf43408545eb6d6b669fa5b875ad44d9ddd`
- RustSec RUSTSEC-2026-0194、RUSTSEC-2026-0195、RUSTSEC-2026-0367、RUSTSEC-2026-0368、RUSTSEC-2026-0369、RUSTSEC-2026-0429、RUSTSEC-2026-0545、RUSTSEC-2026-0548

~~~text
adler2 2.0.1 (| 0BSD OR MIT OR Apache-2.0)
autocfg 1.5.2 (| Apache-2.0 OR MIT)
base64 0.22.1 (alloc,default,std | MIT OR Apache-2.0)
bitflags 2.13.2 (| MIT OR Apache-2.0)
bytemuck 1.25.2 (extern_crate_alloc | Zlib OR Apache-2.0 OR MIT)
byteorder 1.5.1 (default,std | Unlicense OR MIT)
byteorder-lite 0.1.0 (default,std | Unlicense OR MIT)
cfg-if 1.0.5 (| MIT OR Apache-2.0)
color_quant 1.1.0 (| MIT)
crc32fast 1.5.6 (* default,std | MIT OR Apache-2.0)
crossbeam-utils 0.8.23 (目標外)
crunchy 0.2.4 (目標外)
docx-rs 0.4.20 (default,image | MIT)
encoding_rs 0.8.35 (alloc,default | (Apache-2.0 OR MIT) AND BSD-3-Clause)
fax 0.2.7 (| MIT)
fdeflate 0.3.7 (| MIT OR Apache-2.0)
flate2 1.1.10 (any_impl,default,miniz_oxide,runtime_detection,rust_backend | MIT OR Apache-2.0)
gif 0.14.2 (color_quant,default,raii_no_panic,std | MIT OR Apache-2.0)
half 2.7.1 (alloc,default,std | MIT OR Apache-2.0)
image 0.25.9 (bmp,gif,jpeg,png,tiff | MIT OR Apache-2.0)
itoa 1.0.19 (| MIT OR Apache-2.0)
memchr 2.8.4 (alloc,default,std | Unlicense OR MIT)
miniz_oxide 0.8.9 (default,simd,simd-adler32,with-alloc | MIT OR Zlib OR Apache-2.0)
miniz_oxide 0.9.1 (default,simd,simd-adler32,with-alloc | MIT OR Zlib OR Apache-2.0)
moxcms 0.7.11 (avx,default,neon,sse | BSD-3-Clause OR Apache-2.0)
num-traits 0.2.19 (* default,std | MIT OR Apache-2.0)
pdfword-engine 0.1.0 (| 本機)
png 0.18.1 (| MIT OR Apache-2.0)
probe-a 0.0.0 (| 本機)
proc-macro2 1.0.107 (* default,proc-macro | MIT OR Apache-2.0)
pxfm 0.1.30 (| BSD-3-Clause OR Apache-2.0)
quick-error 2.0.1 (| MIT/Apache-2.0)
quick-xml 0.36.2 (encoding,encoding_rs | MIT)
quote 1.0.47 (* default,proc-macro | MIT OR Apache-2.0)
serde 1.0.230 (* default,derive,serde_derive,std | MIT OR Apache-2.0)
serde_core 1.0.230 (* result,std | MIT OR Apache-2.0)
serde_derive 1.0.230 (default | MIT OR Apache-2.0)
serde_json 1.0.157 (* default,std | MIT OR Apache-2.0)
simd-adler32 0.3.10 (const-generics,default,std | MIT)
syn 2.0.119 (clone-impls,default,derive,full,parsing,printing,proc-macro | MIT OR Apache-2.0)
syn 3.0.10 (clone-impls,default,derive,parsing,printing,proc-macro | MIT OR Apache-2.0)
thiserror 2.0.21 (* default,std | MIT OR Apache-2.0)
thiserror-impl 2.0.21 (| MIT OR Apache-2.0)
tiff 0.10.3 (default,deflate,fax,jpeg,lzw | MIT)
unicode-ident 1.0.27 (| (MIT OR Apache-2.0) AND Unicode-3.0)
weezl 0.1.12 (alloc,default,std | MIT OR Apache-2.0)
zerocopy 0.8.66 (* derive,simd,zerocopy-derive | BSD-2-Clause OR Apache-2.0 OR MIT)
zerocopy-derive 0.8.66 (| BSD-2-Clause OR Apache-2.0 OR MIT)
zip 0.6.6 (deflate,flate2 | MIT)
zlib-rs 0.6.9 (rust-allocator,std | Zlib)
zmij 1.0.23 (*  | MIT)
zune-core 0.4.12 (std | MIT OR Apache-2.0 OR Zlib)
zune-core 0.5.4 (std | MIT OR Apache-2.0 OR Zlib)
zune-jpeg 0.4.21 (default,neon,std,x86 | MIT OR Apache-2.0 OR Zlib)
zune-jpeg 0.5.15 (default,neon,std,x86 | MIT OR Apache-2.0 OR Zlib)
~~~

## B

- Cargo.lock `aa4518a796f1f20bd8f9c0712cdd0fbefc6cb75a8a25ca12ea2cd7f05c0d564e`
- word/document.xml `ad14e00352f4bd6995f66aa8a31eebcfa39103735df9beced507bd3217172244`
- RustSec RUSTSEC-2026-0367、RUSTSEC-2026-0368、RUSTSEC-2026-0369、RUSTSEC-2026-0429、RUSTSEC-2026-0545、RUSTSEC-2026-0548

~~~text
adler2 2.0.1 (| 0BSD OR MIT OR Apache-2.0)
arbitrary 1.5.0 (目標外)
bitflags 2.13.2 (| MIT OR Apache-2.0)
bumpalo 3.20.4 (default | MIT OR Apache-2.0)
cfg-if 1.0.5 (| MIT OR Apache-2.0)
convert_case 0.4.0 (| MIT)
crc32fast 1.5.6 (* default,std | MIT OR Apache-2.0)
derive_arbitrary 1.5.0 (目標外)
derive_more 0.99.20 (add,add_assign,as_mut,as_ref,constructor,convert_case,default,deref,deref_mut,display,error,from,from_str,index,index_mut,into,into_iterator,is_variant,iterator,mul,mul_assign,not,rustc_version,sum,try_into,unwrap | MIT)
docx-rust 0.1.11 (| MIT)
equivalent 1.0.3 (| Apache-2.0 OR MIT)
flate2 1.1.10 (any_impl,any_zlib,miniz_oxide,rust_backend,zlib-rs | MIT OR Apache-2.0)
hard-xml 1.43.0 (| MIT)
hard-xml-derive 1.43.0 (| MIT)
hashbrown 0.17.2 (| MIT OR Apache-2.0)
indexmap 2.15.0 (default,std | Apache-2.0 OR MIT)
jetscii 0.5.3 (*  | MIT OR Apache-2.0)
lazy_static 1.5.1 (| MIT OR Apache-2.0)
log 0.4.35 (| MIT OR Apache-2.0)
memchr 2.8.4 (alloc,default,std | Unlicense OR MIT)
miniz_oxide 0.9.1 (default,simd,simd-adler32,with-alloc | MIT OR Zlib OR Apache-2.0)
pdfword-engine 0.1.0 (| 本機)
probe-b 0.0.0 (| 本機)
proc-macro2 1.0.107 (* default,proc-macro | MIT OR Apache-2.0)
quote 1.0.47 (* default,proc-macro | MIT OR Apache-2.0)
rustc_version 0.4.1 (| MIT OR Apache-2.0)
semver 1.0.28 (default,std | MIT OR Apache-2.0)
simd-adler32 0.3.10 (std | MIT)
syn 1.0.109 (* clone-impls,default,derive,parsing,printing,proc-macro,quote | MIT OR Apache-2.0)
syn 2.0.119 (clone-impls,default,derive,extra-traits,parsing,printing,proc-macro | MIT OR Apache-2.0)
syn 3.0.10 (目標外)
thiserror 1.0.69 (*  | MIT OR Apache-2.0)
thiserror-impl 1.0.69 (| MIT OR Apache-2.0)
unicode-ident 1.0.27 (| (MIT OR Apache-2.0) AND Unicode-3.0)
xmlparser 0.13.6 (default,std | MIT/Apache-2.0)
zip 4.6.1 (_deflate-any,deflate,deflate-flate2,deflate-flate2-zlib-rs,deflate-zopfli | MIT)
zlib-rs 0.6.9 (rust-allocator | Zlib)
zopfli 0.8.3 (default,gzip,std,zlib | Apache-2.0)
~~~

## C

- Cargo.lock `707eaef8b1f9dd57e3ebae5f99bcbe7d5d71bb4caa55ea42b5134c13b7c7271a`
- word/document.xml `524732529f8ae359c06f84edf6dbd2aa14e84dc596380aeabcdd3601730af73b`
- RustSec RUSTSEC-2026-0367、RUSTSEC-2026-0368、RUSTSEC-2026-0369、RUSTSEC-2026-0429、RUSTSEC-2026-0545、RUSTSEC-2026-0546、RUSTSEC-2026-0547、RUSTSEC-2026-0548

~~~text
adler2 2.0.1 (| 0BSD OR MIT OR Apache-2.0)
cfg-if 1.0.5 (| MIT OR Apache-2.0)
crc32fast 1.5.6 (* default,std | MIT OR Apache-2.0)
equivalent 1.0.3 (| Apache-2.0 OR MIT)
flate2 1.1.10 (any_impl,miniz_oxide,rust_backend | MIT OR Apache-2.0)
hashbrown 0.17.2 (| MIT OR Apache-2.0)
indexmap 2.15.0 (default,std | Apache-2.0 OR MIT)
memchr 2.8.4 (alloc,default,std | Unlicense OR MIT)
miniz_oxide 0.9.1 (default,simd,simd-adler32,with-alloc | MIT OR Zlib OR Apache-2.0)
pdfword-engine 0.1.0 (| 本機)
probe-c 0.0.0 (| 本機)
quick-xml 0.41.0 (default | MIT)
simd-adler32 0.3.10 (| MIT)
typed-path 0.12.4 (default,std | MIT OR Apache-2.0)
zip 7.3.0 (| MIT)
~~~

## D

- Cargo.lock `1f1360aace722de37b94041df48dc88d9aa18dd232ff7ebae03efe4189b4159f`
- word/document.xml `6153b3c745fcb8d2c6cfadd241028cf43408545eb6d6b669fa5b875ad44d9ddd`
- RustSec RUSTSEC-2026-0367、RUSTSEC-2026-0368、RUSTSEC-2026-0369、RUSTSEC-2026-0429、RUSTSEC-2026-0545、RUSTSEC-2026-0546、RUSTSEC-2026-0547、RUSTSEC-2026-0548

~~~text
adler2 2.0.1 (| 0BSD OR MIT OR Apache-2.0)
autocfg 1.5.2 (| Apache-2.0 OR MIT)
base64 0.22.1 (alloc,default,std | MIT OR Apache-2.0)
bitflags 2.13.2 (| MIT OR Apache-2.0)
bumpalo 3.20.4 (default | MIT OR Apache-2.0)
bytemuck 1.25.2 (extern_crate_alloc | Zlib OR Apache-2.0 OR MIT)
byteorder-lite 0.1.0 (default,std | Unlicense OR MIT)
cfg-if 1.0.5 (| MIT OR Apache-2.0)
color_quant 1.1.0 (| MIT)
crc32fast 1.5.6 (* default,std | MIT OR Apache-2.0)
crunchy 0.2.4 (目標外)
docx-rs 0.4.22 (default,image | MIT)
encoding_rs 0.8.35 (alloc,default | (Apache-2.0 OR MIT) AND BSD-3-Clause)
equivalent 1.0.3 (| Apache-2.0 OR MIT)
fax 0.2.7 (| MIT)
fdeflate 0.3.7 (| MIT OR Apache-2.0)
flate2 1.1.10 (any_impl,any_zlib,default,miniz_oxide,runtime_detection,rust_backend,zlib-rs | MIT OR Apache-2.0)
gif 0.14.2 (color_quant,default,raii_no_panic,std | MIT OR Apache-2.0)
half 2.7.1 (alloc,default,std | MIT OR Apache-2.0)
hashbrown 0.17.2 (| MIT OR Apache-2.0)
image 0.25.10 (bmp,gif,jpeg,png,tiff | MIT OR Apache-2.0)
indexmap 2.15.0 (default,std | Apache-2.0 OR MIT)
itoa 1.0.19 (| MIT OR Apache-2.0)
log 0.4.35 (| MIT OR Apache-2.0)
memchr 2.8.4 (alloc,default,std | Unlicense OR MIT)
miniz_oxide 0.8.9 (default,simd,simd-adler32,with-alloc | MIT OR Zlib OR Apache-2.0)
miniz_oxide 0.9.1 (default,simd,simd-adler32,with-alloc | MIT OR Zlib OR Apache-2.0)
moxcms 0.8.2 (avx,avx_luts,avx_shaper_fixed_point_paths,avx_shaper_paths,default,lut,neon,neon_luts,neon_shaper_fixed_point_paths,neon_shaper_paths,sse,sse_luts,sse_shaper_fixed_point_paths,sse_shaper_paths | BSD-3-Clause OR Apache-2.0)
num-traits 0.2.19 (* default,std | MIT OR Apache-2.0)
pdfword-engine 0.1.0 (| 本機)
png 0.18.1 (| MIT OR Apache-2.0)
probe-d 0.0.0 (| 本機)
proc-macro2 1.0.107 (* default,proc-macro | MIT OR Apache-2.0)
pxfm 0.2.2 (default | BSD-3-Clause OR Apache-2.0)
quick-error 2.0.1 (| MIT/Apache-2.0)
quick-xml 0.41.0 (encoding,encoding_rs | MIT)
quote 1.0.47 (* default,proc-macro | MIT OR Apache-2.0)
serde 1.0.230 (* default,derive,serde_derive,std | MIT OR Apache-2.0)
serde_core 1.0.230 (* result,std | MIT OR Apache-2.0)
serde_derive 1.0.230 (default | MIT OR Apache-2.0)
serde_json 1.0.157 (* default,std | MIT OR Apache-2.0)
simd-adler32 0.3.10 (const-generics,default,std | MIT)
smallvec 1.16.6 (| MIT OR Apache-2.0)
syn 2.0.119 (clone-impls,default,derive,full,parsing,printing,proc-macro | MIT OR Apache-2.0)
syn 3.0.10 (clone-impls,default,derive,parsing,printing,proc-macro | MIT OR Apache-2.0)
thiserror 2.0.21 (* default,std | MIT OR Apache-2.0)
thiserror-impl 2.0.21 (| MIT OR Apache-2.0)
tiff 0.11.3 (default,deflate,fax,jpeg,lzw | MIT)
typed-path 0.12.4 (default,std | MIT OR Apache-2.0)
unicode-ident 1.0.27 (| (MIT OR Apache-2.0) AND Unicode-3.0)
weezl 0.1.12 (alloc,default,std | MIT OR Apache-2.0)
zerocopy 0.8.66 (* derive,simd,zerocopy-derive | BSD-2-Clause OR Apache-2.0 OR MIT)
zerocopy-derive 0.8.66 (| BSD-2-Clause OR Apache-2.0 OR MIT)
zip 8.6.0 (_deflate-any,deflate,deflate-flate2,deflate-flate2-zlib-rs,deflate-zopfli | MIT)
zlib-rs 0.6.9 (rust-allocator,std | Zlib)
zmij 1.0.23 (*  | MIT)
zopfli 0.8.3 (default,gzip,std,zlib | Apache-2.0)
zune-core 0.5.4 (std | MIT OR Apache-2.0 OR Zlib)
zune-jpeg 0.5.15 (default,neon,std,x86 | MIT OR Apache-2.0 OR Zlib)
~~~

## R

- Cargo.lock `b517e04d40bc1d7a5120170331ce2546338332a8793676610a30de7b5f305f4f`
- word/document.xml `524732529f8ae359c06f84edf6dbd2aa14e84dc596380aeabcdd3601730af73b`
- RustSec 0 筆

~~~text
adler2 2.0.1 (| 0BSD OR MIT OR Apache-2.0)
cfg-if 1.0.5 (| MIT OR Apache-2.0)
crc32fast 1.5.6 (*  | MIT OR Apache-2.0)
flate2 1.1.10 (any_impl,miniz_oxide,rust_backend | MIT OR Apache-2.0)
memchr 2.8.4 (alloc,default,std | Unlicense OR MIT)
miniz_oxide 0.9.1 (default,simd,simd-adler32,with-alloc | MIT OR Zlib OR Apache-2.0)
pdfword-engine 0.1.0 (| 本機)
probe-r 0.0.0 (| 本機)
quick-xml 0.41.0 (default | MIT)
rawzip 0.5.3 (alloc,default,std | MIT)
simd-adler32 0.3.10 (| MIT)
~~~
