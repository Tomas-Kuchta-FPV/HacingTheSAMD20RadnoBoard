/* NRF905 test firmware: TX (buttons) or RX, with SPI self-test */
#include <stddef.h>
#include <stdbool.h>
#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#include "definitions.h"

#define IS_RECEIVER   0      /* flash one board with 0, the other with 1 */
#define PAYLOAD_SIZE  32

/* CHECK THE CRYSTAL on your module and pick the matching value:
   4MHz 0xC0, 8MHz 0xC8, 12MHz 0xD0, 16MHz 0xD8, 20MHz 0xE0 (CRC16 on) */
#define CFG_CRC_XOF   0xD8

#define ADDR 0xD4, 0xA1, 0x5C, 0x3B
static const uint8_t address[4] = { ADDR };
static const uint8_t config[10] = {
    0x6C,           /* CH_NO: 433.2 MHz */
    0x00,           /* HFREQ=0, lowest TX power (-10 dBm) */
    0x44,           /* 4-byte TX and RX address */
    PAYLOAD_SIZE,   /* RX payload width */
    PAYLOAD_SIZE,   /* TX payload width */
    ADDR,           /* RX address */
    CFG_CRC_XOF
};

/* One command with CSN framing. tx or rx may be NULL.
   If MCC set SERCOM4 to interrupt mode, add
   while (SERCOM4_SPI_IsBusy()) {} after each WriteRead. */
static void nrf_cmd(uint8_t cmd, const uint8_t *tx, uint8_t *rx, size_t len)
{
    uint8_t in = 0;
    NRF_CSN_Clear();
    SERCOM4_SPI_WriteRead(&cmd, 1, &in, 1);
    while (SERCOM4_SPI_IsBusy()) {}      /* wait */
    for (size_t i = 0; i < len; i++) {
        uint8_t out = tx ? tx[i] : 0;
        SERCOM4_SPI_WriteRead(&out, 1, &in, 1);
        while (SERCOM4_SPI_IsBusy()) {}  /* wait */
        if (rx) rx[i] = in;
    }
    NRF_CSN_Set();
}

static void blink_forever(uint32_t ms)
{
    while (true) {
        LED_Toggle();
        SYSTICK_DelayMs(ms);
    }
}

static void nrf_init(void)
{
    uint8_t cfg_read[sizeof config];
    uint8_t addr_read[sizeof address];

    NRF_CSN_Set();
    NRF_TX_EN_Clear();
    NRF_TRX_CE_Clear();
    NRF_PWR_UP_Set();
    SYSTICK_DelayMs(10);

    nrf_cmd(0x00, config, NULL, sizeof config);     /* W_CONFIG */
    nrf_cmd(0x22, address, NULL, sizeof address);   /* W_TX_ADDRESS */

    nrf_cmd(0x10, NULL, cfg_read, sizeof cfg_read);     /* R_CONFIG */
    nrf_cmd(0x23, NULL, addr_read, sizeof addr_read);   /* R_TX_ADDRESS */

    /* Fast blink = SPI or wiring is broken */
    if (memcmp(cfg_read, config, sizeof config) != 0 ||
        memcmp(addr_read, address, sizeof address) != 0) {
        blink_forever(100);   /* breakpoint here, inspect cfg_read */
    }
}

static bool nrf_send(uint8_t value)
{
    uint8_t payload[PAYLOAD_SIZE] = { value };
    bool done = false;

    nrf_cmd(0x20, payload, NULL, sizeof payload);   /* W_TX_PAYLOAD */
    NRF_TX_EN_Set();
    NRF_TRX_CE_Set();

    for (int i = 0; i < 50 && !done; i++) {         /* packet takes ~7 ms */
        SYSTICK_DelayMs(1);
        done = NRF_DR_Get();
    }

    NRF_TRX_CE_Clear();
    NRF_TX_EN_Clear();
    return done;
}

static uint8_t read_button(void)
{
    if (!BTN_1_Get()) return 1;
    if (!BTN_2_Get()) return 2;
    if (!BTN_3_Get()) return 3;
    if (!BTN_4_Get()) return 4;
    return 0;
}

int main(void)
{
    SYS_Initialize(NULL);
    SYSTICK_TimerStart();
    LED_Clear();
    nrf_init();

    /* One long flash = self-test passed */
    LED_Set();
    SYSTICK_DelayMs(1000);
    LED_Clear();

#if IS_RECEIVER
    NRF_TRX_CE_Set();                /* TX_EN low + CE high = receive */
    while (true) {
        if (NRF_DR_Get()) {          /* address and CRC matched */
            uint8_t payload[PAYLOAD_SIZE];
            NRF_TRX_CE_Clear();
            nrf_cmd(0x24, NULL, payload, sizeof payload);  /* R_RX_PAYLOAD */
            if (payload[0] >= 1 && payload[0] <= 4) {
                LED_Toggle();        /* breakpoint here to see the value */
            }
            NRF_TRX_CE_Set();
        }
    }
#else
    uint8_t last = 0;
    uint32_t ticks = 0;
    while (true) {
        uint8_t button = read_button();
        if (button && (button != last || ++ticks >= 30)) {
            if (!nrf_send(button)) {
                blink_forever(500);  /* slow blink = DR never went high */
            }
            LED_Toggle();
            ticks = 0;
        }
        if (!button) LED_Clear();
        last = button;
        SYSTICK_DelayMs(10);
    }
#endif
    return EXIT_FAILURE;
}
