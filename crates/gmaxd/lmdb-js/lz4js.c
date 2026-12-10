/* lmdb-js 3.5.12's own LZ4 (dependencies/lz4/lib), its functions kept
 * private to this file, or renamed where lz4.c leaves them external, so they
 * cannot clash with the liblz4 another crate links; and the compression step
 * of its Compression::compress (src/compression.cpp). */
#define LZ4LIB_VISIBILITY static
#define LZ4_PUBLISH_STATIC_FUNCTIONS
#define LZ4_loadDict_internal lmdbjs_LZ4_loadDict_internal
#define LZ4_compress_forceExtDict lmdbjs_LZ4_compress_forceExtDict
#define LZ4_decompress_safe_forceExtDict lmdbjs_LZ4_decompress_safe_forceExtDict
#define LZ4_decompress_safe_partial_forceExtDict lmdbjs_LZ4_decompress_safe_partial_forceExtDict
#define LZ4_compress_destSize_extState lmdbjs_LZ4_compress_destSize_extState
#include "lz4.c"

int lmdbjs_lz4_bound(int size) { return LZ4_COMPRESSBOUND(size); }

/* LZ4_loadDict resets the stream, so each call compresses against the
 * dictionary alone, as lmdb-js's thread-local stream does. */
int lmdbjs_lz4_compress(const char* dict, int dict_size, const char* src, int src_size, char* dst, int dst_capacity) {
	LZ4_stream_t* stream = LZ4_createStream();
	if (!stream) return 0;
	LZ4_loadDict(stream, dict, dict_size);
	int written = LZ4_compress_fast_continue(stream, src, dst, src_size, dst_capacity, 1);
	LZ4_freeStream(stream);
	return written;
}
