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

The simulated result makes a retained upper SPD page the leading explanation on the 5700X. The actual selected page and
the operation that last changed it on the physical machine remain unknown. A separate PawnIO consumer reported similar
behaviour with BlackSharp 1.0.4. The LHM transport tested here lacks the optional receive-byte interface used in
BlackSharp's page recovery. [Upstream report](https://github.com/Blacktempel/BlackSharp.Hardware/issues/1) · [Page recovery](https://github.com/Blacktempel/BlackSharp.Hardware/blob/8aa8767c6ba6ae57b966498a82d048848ea8e448/BlackSharp.Hardware.Memory/Access/MemorySMBusAccess.cs#L656-L689) · [LHM transport](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/825536d1f9fbee053c1bd93a3f43dc3d562bcf88/LibreHardwareMonitorLib/KernelDriver/PawnIo/Memory/PawnIoMemorySMBusTransport.cs#L15)

## Next observation

At the next naturally occurring cold start, capture the first successful provider discovery and the page selections
its ordinary reads make. Compare those with the first subsequent failure on the same hardware. Keep provider versions,
controller, addresses, lock outcomes and elapsed time alongside both traces. This is a provider investigation. The
evidence does not establish that increasing TMR's startup timeout would recover these DIMMs.

[TMR hardware capture history](122-timings-and-temperatures.md#hardware-captures-before-the-preview)
