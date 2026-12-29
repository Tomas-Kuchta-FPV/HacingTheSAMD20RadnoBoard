# SSTVonNRF905
This is a system that takes a board I found turns it into a serial modem and relays images through it.  

## Instalation and usage
### Flashing instructions for the modem
1. Compile or download the precompiled binary
2. flash using a picoprobe or other J-tag debugger `srec_cat dist/default/production/NRF905modem.X.production.hex -intel -crop 0 0x40000 -o /tmp/flash.hex -intel && openocd -f interface/cmsis-dap.cfg -f target/at91samdXX.cfg -c "program /tmp/flash.hex verify reset exit"`

### Flashing the ESP version
Open it in ardino IDE make sure it's the right dev board and enable `CDC on boot`.  

#### Pinout
| SuperMini | SAM board |
| :--- | :--- |
| GPIO20 | PA00 (TX) |
| GPIO21 | PA01 (RX) |
| GND | GND |
| 3V3 | 3.3 V (only if the ESP powers it) |

### SDR - experimental
```shell
pip install numpy pillow
python3 sstv_sdr_decode.py your_recording.complex16s
```

### Rust program
1. `cargo build --release`
2. run it with `./target/release/sstv ${SERPORT}`
