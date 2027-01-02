# AX200 experimental WPA2 connection path

After enabling and scanning on the AX200 API 72 branch, select a visible
WPA2-Personal/CCMP access point in Aurora, press Connect and enter its password.
The desktop sends the password through a private pipe, clears the input buffer,
and shows association, WPA authentication, DHCP, then the assigned IPv4, DNS
and gateway only after the relevant checks pass. The Test button performs an
explicit DNS query for example.com and a TCP handshake on port 443; it does not
perform TLS or HTTP. Minimize the Network window to retain the session. Closing
it or pressing Disconnect stops the session. On failure, Details and
/proc/network show the firmware stage and completion count. Re-enable and scan
again after stopping.

Equivalent terminal commands (run only against a network you can access):

    mirage-wifi enable
    mirage-wifi scan
    mirage-wifi results
    mirage-wifi connect <BSSID>

Enter the passphrase on standard input (TTY echo is disabled if a TTY is
available). After CONNECTED, the session accepts `test`, `resolve example.com`,
`tcp example.com 443`, and `disconnect`. No passwords on argv, no key
persistence, no association or address reported solely from scan results.

## Scope and limitations

The Rust driver uses an explicit firmware-version allow-list, fresh regulatory
MCC/NVM TX admission, a time event, management and data TFH queues, matched
TX completion and AP authentication/association response, and an associated
MAC/DTIM/station update. Unknown firmware variants, invalid regulatory
profiles, denied station channels, invalid replies, and DMA ownership failures
are rejected.
The 2.4 GHz path is experimental. DMA remains identity/untranslated, not IOMMU
isolated. On unrecoverable hardware failures the existing stop/quarantine path
is used. The raw link interface requires existing privileged DMA/MMIO authority
and is intentionally restricted to the selected BSSID and EAPOL or protected
non-QoS frames. It is not a general network-device ABI or per-process socket.

The native C WPA2 session uses the existing hostap-derived PBKDF2/HMAC SHA1
implementation, WPA2-PSK PTK, MIC/replay checks, AES key unwrap, software CCMP
and separate GTK receive keys. This is a native narrow supplicant backend,
not a port of the complete upstream wpa_supplicant daemon. Only visible
WPA2-PSK/CCMP without required PMF is supported. WPA3, enterprise, TKIP, QoS,
rekey/roaming, automatic renewal, IPv6 and TLS are not implemented. The session
stops at lease expiration, rekey or loss of transport. Keys remain in the
single controlling process. The DHCP DORA, ARP, IPv4, UDP, DNS A and TCP
handshake probe are userspace functionality; no AF_INET POSIX socket service,
TCP stream transfer, systemwide DNS or TLS is claimed. No hardware crypto or
DMA isolation is claimed. Do not treat this as a production security stack.

## Validation

`make -C userspace/network host-check` exercises offline framing, WPA passphrase,
AES, EAPOL/PTK/MIC/key unwrap, independent CCMP vectors, tampering and replay.
`make -C userspace/desktop host-check` exercises UI/selection/password input
and desktop regressions. Native C utilities and desktop can be built against the
Mirage sysroot. A full Rust kernel build and live radio validation are still
required on the actual target before claiming a working connection.

Intel interface facts referenced: Linux v6.12 iwlwifi fw/api/tx.h, rs.h, rx.h,
mac.h, sta.h, commands.h, time-event.h; pcie/tx-gen2.c; mvm/tx.c,
mvm/mac-ctxt.c, mvm/time-event.c; iwl-csr.h and iwl-nvm-parse.c.
The Mirage Rust encoders and control code are original; no Linux implementation
was imported. Upstream reference files retain their respective SPDX licenses.


## Firmware-enable regression fix

Live startup receives the parsed firmware end as its command scratch page.
The eight-page tail layout is command scratch, two management TFD pages and
one management byte-count page, two data TFD pages and one data byte-count
page, then TX payload. The previous startup guard incorrectly expected the
command page to be the final allocated page, rejecting the expanded layout
after receiving ALIVE. Startup now validates the common layout before
programming hardware, and the Rust host test covers matching and mismatching
firmware boundaries. No DMA authorization checks are bypassed.


## World-profile station admission

A Dell scan reported MCC 00, channels 1–11, and association was denied
before any frame was posted. The original admission mistakenly required a
non-world MCC and IBSS permission (an ad-hoc role this driver does not use).
The station path now distinguishes the valid, 20 MHz and active-scan bits
in the NVM and applied MCC profile from IBSS, radar, indoor and uniform
spreading flags. It admits a selected **actual infrastructure AP beacon**
on enabled 2.4 GHz channels 1–11 with both profiles permitting the channel.
A world roaming profile may use the station-only beacon path; this does not
enable active scanning, an AP, mesh, IBSS, wider bandwidth or other channels.
A stale scan is refreshed passively before association (30-second freshness
limit). Firmware CHUB MCC notices are applied by the firmware MCC command;
unknown/conflicting location notifications while TX is admitted terminate the
session. No user or hard-coded country override, RF power change, firmware
patch, radar/DFS relaxation or override of invalid channels is implemented.
When the host denies a join before preparing a queue, the radio and scans
stay available. Linux wireless regulatory processing documentation and
Intel's fw/api/nvm-reg.h and iwl-nvm-parse channel definitions were consulted:
https://wireless.docs.kernel.org/en/latest/en/developers/regulatory/processing_rules.html

Additional diagnostics: ax200_nvm_2g, ax200_reg_tx and the exact
ax200_link_stage in Aurora and mirage-wifi. Host coverage includes world AP
station admission, non-world passive denial, invalid/indoor/radar/unsupported
bandwidth denial, beacon origin check and MCC notification decoding.

## AX200 TVQM allocation and recovery correction

After the world-profile fix the Dell reached the management queue response but
reported `peer-queue-response-rejected`, which previously combined bad payload
size and nonzero firmware flags. Match the v6.1 22000 transport: 16-entry
management TFD ring (size code 1), 256-entry data ring (size code 5). Both
legacy and version 3 commands use their respective ABI and the shared DMA
layout reserves the full ring extents, separate byte-count tables and payload.
The management descriptor index wraps at 16 and data at 256; the scheduler
write pointer wraps at 256 and the TX command sequence uses the descriptor
index. A matched reply must be eight bytes, have no failure flags and identify
a valid non-command queue. Mask the initial scheduler pointer to eight bits;
the reserved word is not a status field.

The driver captures the actual reply before validation and retains it across
safe stop/quarantine. Run `mirage-wifi queue-status` **before** re-enabling
after a failed attempt to get the API, TID, payload length, queue ID, flags,
pointer, reserved word and exact failing stage. The UI now distinguishes a
failed adapter from a user-disabled adapter and offers Retry when safe; this
re-enables the firmware but does not reuse credentials or claim a connection.
DMA ownership and stop/quarantine checks remain unchanged.

Reference: Linux v6.1 iwlwifi
[`fw/api/txq.h`](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/fw/api/txq.h),
[`queue/tx.c`](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/queue/tx.c),
[`mvm/sta.c`](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/mvm/sta.c),
and [`cfg/22000.c`](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/cfg/22000.c).
This is an ABI correction, not hardware confirmation of a successful
association. The original screenshot did not provide the exact queue reply.

## Legacy response flag 1 compatibility

The next physical Dell run returned API 0, TID 15, length 8, queue 1,
flags 0x0001, write pointer 0, reserved 0. Linux v6.1
[`iwl_txq_alloc_response`](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/queue/tx.c)
does not reject the response flags; it validates the size, queue number
and uniqueness, then initializes the scheduler pointer. The header describes
flags as set on failure but does not define the actual flag values. Do not
assert that bit 0 implies success. For this specific API-72 legacy interface
only, admit exactly flag 1 with zero reserved word and a valid, unused,
non-command queue, provisionally. All other nonzero flags remain rejected.
No change to DMA authority, regulatory checks, timeout or quarantine behavior.

The first actual unicast authentication TX must complete with the matched
queue/consumer index and successful acknowledgement status. Only an actual
AP reply can advance authentication and association, and only then may the
data queue be provisioned. The SCD consumer SSN is normalized to the
256-entry pointer space as in the reference transport. Data TX similarly
requires matching completion; WPA2 and DHCP still require their real responses.
`mirage-wifi queue-status` retains the management reply and reports separate
management/data TX proof, even if a later stage stops the adapter.

## API 72 session protection and firmware fault tracing

The Dell report showed ALIVE 0xcafe, completed passive scan, 22 host commands,
21 responses and CSR_INT 0x82000000. According to Intel's CSR definitions this
is FH_RX (bit 31) plus uCode software error (bit 25), not the DMA hardware
error bit (29). The old report did not preserve the outstanding command;
the exact trigger is not proven by the aggregate counters.

The matching 1,329,780-byte iwlwifi-cc-a0-72.ucode sample (Git blob
05285d845d8afd5e7890766d248b2c6c4e6aafd6) advertises capability 54,
SESSION_PROTECTION_CMD, MAC_CONF group 3 opcode 5 version 1, and group 3
opcode 0xfb notification version 2. It does not advertise the old
0x29 TIME_EVENT_CMD. Select the new API using firmware TLVs, not device
identity or an assumed API version. Refuse unverified layouts before
starting peer initialization.

Send the 24-byte association session protection request, wait for the
matching command completion and a successful start notification for MAC 0
and association configuration 0, then allow management TX. Reject a
denial, timeout, invalid notification or ended session. The separately
admitted legacy path is retained only for explicit matching legacy
command/notification versions. No regulatory, DMA or TX acknowledgement
gate is removed. Successful session protection is not proof of association.

On failure, run `mirage-wifi queue-status | head -n 18` before Retry.
The report includes the last command group/opcode/index, matched completion,
the failing association phase, protection API and start state, and raw CSR
snapshot. A uCode error still stops the adapter and releases or quarantines
DMA only under the existing ownership/quiescence rules.

References: Linux v6.1
[CSR definitions](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/iwl-csr.h),
[firmware capabilities](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/fw/file.h),
[MAC configuration opcodes](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/fw/api/mac-cfg.h),
[session protection structures](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/fw/api/time-event.h),
and [session scheduling](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/mvm/time-event.c).
The codecs have regression fixtures for the observed capability/version
records, the request layout and notification validation. Physical AX200
association, WPA, DHCP and internet connectivity must still be tested.

Validation for this change: network and desktop host regression suites
passed, and the network static target ELF passed validation. The Rust
codec suite and fresh kernel/image boot are not run in the editing
environment because rustc/cargo and QEMU are unavailable.

## Physical authentication/association accepted; station update ABI

The next Dell run on the session-protection commit reported 24 commands,
23 responses, session protection started, two matched management TX
completions and a firmware software error on group 0x01 opcode 0x18 at
command slot 23. The last high-level phase was associated-mac-config.
Since the station update is submitted only after both acknowledged
management frames, their successful matching AP responses, a fresh DTIM
beacon and the associated MAC command completion, this demonstrates
progress past authentication/association on the air. It is not proof of
WPA authentication, data transport or DHCP.

The old inline station update changed the aggregation-disable mask to
0xfffe, with the corresponding MODIFY flag set, before the TID-0 queue
existed and without a block-ack agreement. It also reused the ADD BSSID
and copied the local AID into the remote AP station record. The reference
non-QoS station update (Linux v6.1 iwl_mvm_update_sta /
iwl_mvm_sta_send_to_fw) uses MODIFY, leaves the address zero, sets no
modify-mask bits, and retains aggregation disabled. The local AID is
already programmed into MAC_CONTEXT_CMD; the remote AP is not a client
associated to Mirage. Encode the 48-byte update separately and retain
all existing command, AP, regulatory, DMA and queue admission checks.
No aggregation or HT/WMM support is claimed.

The queue-status output now retains independent historical proof of a
successful AP authentication response, the AP-assigned local AID, MAC
command completion, station update success and data queue allocation.
These fields do not change the operational link state on a failed
connection. The station phase is now independently named
associated-station-update. Run `mirage-wifi queue-status | head -n 19`
before retry if a failure remains.

Reference: Linux v6.1
[station command ABI](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/fw/api/sta.h),
[station encoder](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/mvm/sta.c),
[update flags](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/mvm/sta.h),
[association transition](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/mvm/mac80211.c)
and [station MAC context](https://github.com/torvalds/linux/blob/v6.1/drivers/net/wireless/intel/iwlwifi/mvm/mac-ctxt.c).

Validation: network, WPA2 host checks and desktop regressions passed,
and the network target ELF was rebuilt and verified. The new Rust
fixture and fresh kernel/image boot remain untested in this environment
(no rustc/cargo or QEMU); physical station update and data exchange
still require a Dell run.
