# TODO 147 — Diagnose intermittent DDR4 DIMM discovery in LibreHardwareMonitor

On a Ryzen 7 5700X with four 16 GiB DDR4 modules, one LHM launch exposed temperatures for all four DIMMs. Another
returned CPU readings after 14.7 seconds but still had no DIMM temperatures at 75 seconds. The question is where
the four DIMMs disappear during otherwise successful startup.

## What reproduced on 2026-12-18

1. A standalone LHM library session after 24 min 33 s idle returned `slots=0, type=Other, complete=False`,
   while Windows enumerated four modules. Only aggregate physical and virtual memory appeared across 61 updates.
   The session used the existing PawnIO service with TMR and the web server closed.
2. An instrumented library session after a further 25 min 45 s idle reproduced the result. Both AMD PIIX4 controllers
   opened and both attempts to acquire exclusive bus access succeeded, in 0.001 and 0.002 ms. Four addresses
   (0x50–0x53) on controller 0 answered on both passes. Offset 0 failed the DDR4 size check and offset 2 lacked
   the usual DDR3, DDR4 or DDR5 type byte. BlackSharp returned zero slots. The observations came from transfers that
   normal discovery already makes. The raw trace, exit receipt and reproduction sources are in the private lab baseline.
3. Off-host, the same BlackSharp.Hardware.Memory 1.0.0 DLL initially recognised a simulated two-page DDR4 EEPROM.
   An ordinary upper-page read left page 1 selected. A new provider on that simulated bus reported `Other`.
   Setting only the simulated page back to 0 restored DDR4 detection.

The simulated result pointed to a retained upper SPD page on the 5700X. A separate PawnIO consumer reported similar
behaviour with BlackSharp 1.0.4. The original LHM transport lacks the optional receive-byte interface used in
BlackSharp's page recovery. [Upstream report](https://github.com/Blacktempel/BlackSharp.Hardware/issues/1) · [Page recovery](https://github.com/Blacktempel/BlackSharp.Hardware/blob/8aa8767c6ba6ae57b966498a82d048848ea8e448/BlackSharp.Hardware.Memory/Access/MemorySMBusAccess.cs#L656-L689) · [LHM transport](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/825536d1f9fbee053c1bd93a3f43dc3d562bcf88/LibreHardwareMonitorLib/KernelDriver/PawnIo/Memory/PawnIoMemorySMBusTransport.cs#L15)

## Physical reproduction and provider fix

LHM commit `5c07fa9` implements `IMemorySMBusReceiveByteTransport` in the PawnIO adapter. This lets BlackSharp
issue a commandless SMBus receive-byte operation and distinguish a missing acknowledgement from a timeout.
BlackSharp 1.0.0 already knows how to check the upper-page manufacturing signature, select page 0 and verify its header.

On the same boot of the signed-out 5700X, the original adapter again exposed zero slots for 61 updates. With the
fix, the read at 0x30 succeeded on controller 0. BlackSharp recognized the upper-page signature and the page-status
read at 0x36 returned `DeviceMissing`. Its ordinary page-0 selection succeeded, the next read at 0x36 acknowledged
and the lower header identified DDR4. The provider discovered four slots in 3.693 s. All four DIMM temperatures were
numeric at 3.700 s and at the two later observations through update 61. The provider still marked the overall scan
incomplete. Controller 1 timed out during enumeration.

The successful provider subsequently selected page 0 then page 1 four times while reading SPD. The last successful
selector was 0x37 (page 1). The next launch with the original adapter again failed header identification on all four
addresses and exposed zero DIMM temperatures through update 61. On the same boot, the uninstrumented WinForms package
with the fix exposed all four temperatures at 13.816 s on its normal loopback feed and on the next two refreshes.
The private hardware baseline holds the chronological traces, receipts and regression replay under `dimm-page-recovery/`.

Upstream review and the first published build containing the fix are tracked in [TODO 146](146-lhm-upstream-integration.md).
[LHM PR #2697](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2697) · [TMR hardware capture history](122-timings-and-temperatures.md#hardware-captures-before-the-preview)
