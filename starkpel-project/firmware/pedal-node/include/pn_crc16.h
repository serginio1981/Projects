#ifndef PN_CRC16_H
#define PN_CRC16_H

/*
 * CRC-16/CCITT-FALSE.
 *
 * Parameters: polynomial 0x1021, initial value 0xFFFF, no input reflection,
 * no output reflection, final XOR 0x0000.
 *
 * The implementation is bit-serial (no lookup table): the frames of this
 * protocol are at most 14 bytes long, so the table would cost more flash than
 * the time it saves.
 */

#include <stddef.h>
#include <stdint.h>

#define PN_CRC16_POLY 0x1021u
#define PN_CRC16_INIT 0xFFFFu

/*
 * Continues a CRC computation. Start with crc = PN_CRC16_INIT.
 * data may be NULL only if len is 0.
 */
uint16_t pn_crc16_update(uint16_t crc, const uint8_t *data, size_t len);

/* One-shot CRC over a buffer. An empty buffer yields PN_CRC16_INIT. */
uint16_t pn_crc16(const uint8_t *data, size_t len);

#endif /* PN_CRC16_H */
