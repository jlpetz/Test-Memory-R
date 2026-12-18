TMR's configs

cold-warm.tmrplan.json measures read latency before and after a stability block, then runs
a bandwidth test. Open it in Run setup > Plan builder or run tmr config=cold-warm.tmrplan.json.
See docs\plan-manifests.md for the file format, allocation choices and charts.

Put your own here, TM5 .cfg files or TMR .json configs, and run one by its name:

    tmr config=my_tm5.cfg

A config= that isn't in the folder you run tmr from is looked for here. TMR needs no config:
tmr plan=stability starts its built-in stability plan (plan= picks another; tmr --help lists
them). A plain tmr displays help and runs nothing. Double-clicking opens the window, where
Start begins the run.

demo_comprehensive_test.json and demo_tm5_compatible.json are TMR's examples, which
tmr --create-demo-configs writes again. An upgrade never overwrites a file here, and an uninstall
leaves this folder.

access_geometry.json compares spacing and adjacent-line grouping in SimpleTest and Mem-Sequence.
It includes groups of 1, 2, 4, 8 and 16 lines. See docs\tests\access-geometry.md for the settings
and a sample command. This additional example ships with the installer; --create-demo-configs
regenerates only the two demo files above.
