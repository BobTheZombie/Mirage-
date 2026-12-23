#ifndef _MIRAGE_ACCEL_H
#define _MIRAGE_ACCEL_H
#include <stdint.h>
#include <stddef.h>
#include <features.h>
__BEGIN_DECLS
enum {
    MIRAGE_ACCEL_SSE2=1u<<0, MIRAGE_ACCEL_AVX2=1u<<1,
    MIRAGE_ACCEL_BMI1=1u<<2, MIRAGE_ACCEL_BMI2=1u<<3,
    MIRAGE_ACCEL_AES=1u<<4, MIRAGE_ACCEL_SHA=1u<<5,
    MIRAGE_ACCEL_CRC32C=1u<<6, MIRAGE_ACCEL_INVARIANT_TSC=1u<<7
};
/* Current CPU features; AVX2 additionally requires OSXSAVE and XCR0[2:1].
 * Hardware paths require uniform exposed ISA across admitted MTSS CPUs. */
uint32_t mirage_accel_features(void);
unsigned mirage_ctz64(uint64_t value); /* zero -> 64 */
uint64_t mirage_pdep64(uint64_t value,uint64_t mask);
uint64_t mirage_pext64(uint64_t value,uint64_t mask);
uint32_t mirage_crc32c(uint32_t previous,const void *data,size_t size);
/* XOR non-overlapping buffers or exact in-place aliases; no partial overlap. */
void mirage_xor_bytes(void *dst,const void *a,const void *b,size_t size);
/* AES-128 single-block primitive, not an authenticated encryption mode.
 * Returns -1 without modifying output if AES-NI is unavailable. */
int mirage_aes128_encrypt_block(uint8_t out[16],const uint8_t in[16],const uint8_t key[16]);
/* SHA-256 single 64-byte compression block; host-endian state words.
 * Caller supplies standard IV, padding and length for a full digest. */
void mirage_sha256_compress(uint32_t state[8],const uint8_t block[64]);
__END_DECLS
#endif
