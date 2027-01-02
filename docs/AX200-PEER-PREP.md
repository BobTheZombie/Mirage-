# AX200 selected-peer preparation

The preceding build received physical access-point beacons on a Dell with
8086:2723 and API 72 firmware, surfaced their BSSIDs, channels and RSSI in Aurora,
and allowed selecting a BSSID. The new opt-in preparation command is:

    mirage-wifi enable
    mirage-wifi scan
    mirage-wifi prepare <BSSID from scan results>
    mirage-wifi status

Alternatively select a visible network and press **Prepare**. This is not
Connect: no authentication/association frames, keys, EAPOL or IP traffic are
sent. The driver preserves the unassociated/link-down state. A successful
preparation reports a firmware-confirmed queue ID and initial write pointer,
with zero published TX descriptors. Disable then enable to select another
peer or scan again. Do not use another person's network without permission.

The existing root/capability checks and identity-DMA admission still apply;
no translated domain is claimed. A live boot reserves a 21-page tail: command scratch, one 16-entry
management TFD page, management byte-count page, 16 pages for a 256-entry
data ring, data byte-count page, and one TX payload page. No ring doorbell is written. Recheck firmware profile, actual
scan cache and refreshed NVM/MCC 2.4 GHz channel admission before provisioning
PHY, binding, unassociated MAC, station and management TX queue. Errors stop
the device or keep DMA memory quarantined if quiescence cannot be proved.

## Reference audit

Intel interface facts inspected in Linux v6.12: iwlwifi
`fw/api/phy-ctxt.h`, `binding.h`, `sta.h`, `txq.h`, `datapath.h`,
`commands.h`, `fw/file.h`; driver behavior checked in
`mvm/phy-ctxt.c`, `mvm/sta.c`, `mvm/binding.c`, `mvm/tx.c` and
`pcie/tx-gen2.c`. These are interface/behavior references, not imported Linux
implementation; the Mirage Rust encoders and lifecycle code are original.
Linux reference files carry their respective SPDX notices. The implementation
is experimentally gated to the legacy discrete AX200 firmware profile.
