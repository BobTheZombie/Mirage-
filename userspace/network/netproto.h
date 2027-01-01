#ifndef MIRAGE_NETPROTO_H
#define MIRAGE_NETPROTO_H
/* Allocation-free framing primitives for a future supervised networkd.
 * These do not open sockets, drive hardware, authenticate, or install leases. */
#include <stddef.h>
#include <stdint.h>
typedef struct {
    uint8_t type, address[4], server[4], mask[4], router[4], dns[4];
    uint32_t lease;
    unsigned present;
} DhcpReply;
enum { DHCP_SERVER=1, DHCP_MASK=2, DHCP_ROUTER=4, DHCP_DNS=8, DHCP_LEASE=16 };
size_t dhcp_request(uint8_t *out,size_t cap,uint32_t xid,const uint8_t mac[6],
                    const uint8_t requested[4],const uint8_t server[4]);
int dhcp_reply(const uint8_t *buf,size_t len,uint32_t xid,const uint8_t mac[6],DhcpReply *out);
size_t dns_query(uint8_t *out,size_t cap,uint16_t id,const char *name,uint16_t type);
/* A/AAAA response only. Requires matching ID/question and answer owner.
 * Compressed names, TC, malformed fields, and loops are handled safely.
 * No CNAME chasing or DNSSEC. The caller still must validate source endpoint. */
int dns_answer(const uint8_t *buf,size_t len,uint16_t id,const char *name,uint16_t type,uint8_t out[16]);
typedef struct {uint16_t opcode;uint8_t sender_mac[6],sender_ip[4],target_mac[6],target_ip[4];} ArpPacket;
size_t arp_encode(const ArpPacket *packet,uint8_t *out,size_t cap);
int arp_decode(const uint8_t *buf,size_t len,ArpPacket *packet);
typedef struct {uint16_t source,dest,window;uint32_t seq,ack;uint8_t flags;const uint8_t *data;size_t len;} TcpSegment;
int tcp_segment(const uint8_t *src,const uint8_t *dst,int version,const uint8_t *buf,size_t len,TcpSegment *out);
/* Only parse the frame. EAPOL contents are untrusted until a real
 * supplicant verifies handshake MICs, replay counters and credentials. */
int eapol_frame(const uint8_t *buf,size_t len,uint8_t *type,const uint8_t **payload,size_t *payload_len);
typedef struct {
    uint16_t key_info,key_length;
    uint64_t replay_counter;
    const uint8_t *nonce,*mic,*key_data;
    size_t key_data_length;
} EapolKey;
/* Structural RSN EAPOL-Key parsing for conventional 16-byte MIC frames.
 * Not MIC verification, anti-replay state, encryption, or key install. */
int eapol_rsn_key(const uint8_t *buf,size_t len,EapolKey *key);
#endif
