# SSTVonNRF905
This is a system that takes a board I found turns it into a serial modem and relays images through it.  

## Instalation and usage
### Flashing instructions for the modem
1. Compile or download the precompiled binary
2. flash using a picoprobe or other J-tag debugger `srec_cat dist/default/production/NRF905modem.X.production.hex -intel -crop 0 0x40000 -o /tmp/flash.hex -intel && openocd -f interface/cmsis-dap.cfg -f target/at91samdXX.cfg -c "program /tmp/flash.hex verify reset exit"`

### Rust program
1. `cargo build --release`
2. run it with `./target/release/sstv ${SERPORT}`
