/* NRF905 <-> UART modem. Same firmware on both boards.
   Serial -> radio: 32-byte blocks (a shorter block is zero-padded
   after 50 ms of silence). Radio -> serial: always 32 bytes. */
#include <stddef.h>
#include <stdbool.h>
#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#include "definitions.h"

#define BLOCK        32
#define IDLE_MS      50
#define CFG_CRC_XOF  0xD8   /* 16 MHz crystal, CRC16 */

#define ADDR 0xD4, 0xA1, 0x5C, 0x3B
static const uint8_t address[4] = { ADDR };
static uint8_t config[10] = {
    0x6C, 0x00, 0x44, BLOCK, BLOCK, ADDR, CFG_CRC_XOF
};

static void nrf_cmd(uint8_t cmd, const uint8_t *tx, uint8_t *rx, size_t len)
{
    uint8_t in = 0;
    NRF_CSN_Clear();
    SERCOM4_SPI_WriteRead(&cmd, 1, &in, 1);
    while (SERCOM4_SPI_IsBusy()) {}
    for (size_t i = 0; i < len; i++) {
        uint8_t out = tx ? tx[i] : 0;
        SERCOM4_SPI_WriteRead(&out, 1, &in, 1);
        while (SERCOM4_SPI_IsBusy()) {}
        if (rx) rx[i] = in;
    }
    NRF_CSN_Set();
}

static void nrf_listen(void)
{
    NRF_TRX_CE_Clear();
    NRF_TX_EN_Clear();
    SYSTICK_DelayMs(1);
    NRF_TRX_CE_Set();
}

static void nrf_init(void)
{
    uint8_t check[sizeof config];

    NRF_CSN_Set();
    NRF_TX_EN_Clear();
    NRF_TRX_CE_Clear();
    NRF_PWR_UP_Set();
    SYSTICK_DelayMs(10);

    nrf_cmd(0x00, config, NULL, sizeof config);
    nrf_cmd(0x22, address, NULL, sizeof address);
    nrf_cmd(0x10, NULL, check, sizeof check);

    while (memcmp(check, config, sizeof config) != 0) {
        LED_Toggle();               /* fast blink = radio not answering */
        SYSTICK_DelayMs(100);
    }
}

static void nrf_send(const uint8_t *block)
{
    NRF_TRX_CE_Clear();
    nrf_cmd(0x20, block, NULL, BLOCK);
    NRF_TX_EN_Set();
    NRF_TRX_CE_Set();
    for (int i = 0; i < 50; i++) {
        SYSTICK_DelayMs(1);
        if (NRF_DR_Get()) break;    /* packet sent */
    }
    nrf_listen();
}

static void nrf_config(const uint8_t *b)
{
    config[0] = b[5];                  /* channel */
    config[1] = (b[6] & 3) << 2;       /* TX power */
    NRF_TRX_CE_Clear();
    nrf_cmd(0x00, config, NULL, sizeof config);
    nrf_listen();
}

int main(void)
{
    static uint8_t uart_in[BLOCK];
    static uint8_t uart_out[BLOCK];
    uint8_t block[BLOCK];
    size_t last_count = 0;
    uint32_t idle = 0;

    SYS_Initialize(NULL);
    SYSTICK_TimerStart();
    LED_Clear();
    nrf_init();

    LED_Set();
    SYSTICK_DelayMs(1000);
    LED_Clear();

    nrf_listen();
    SERCOM1_USART_Read(uart_in, BLOCK);

    while (true) {
        /* radio -> serial */
        if (NRF_DR_Get()) {
            while (SERCOM1_USART_WriteIsBusy()) {}
            NRF_TRX_CE_Clear();
            nrf_cmd(0x24, NULL, uart_out, BLOCK);
            NRF_TRX_CE_Set();
            SERCOM1_USART_Write(uart_out, BLOCK);
            LED_Toggle();
        }

        /* serial -> radio */
        size_t count = SERCOM1_USART_ReadCountGet();
        bool full = !SERCOM1_USART_ReadIsBusy();
        idle = (count == last_count) ? idle + 1 : 0;
        last_count = count;

        if (full || (count > 0 && idle >= IDLE_MS)) {
            size_t len = full ? BLOCK : count;
            if (!full) SERCOM1_USART_ReadAbort();
            memset(block, 0, BLOCK);
            memcpy(block, uart_in, len);
            SERCOM1_USART_Read(uart_in, BLOCK);   /* listen again first */
            last_count = 0;
            idle = 0;
            if (block[0] == 0xA5 && block[1] == 9) {   /* local command */
                nrf_config(block);
                while (SERCOM1_USART_WriteIsBusy()) {}
                memcpy(uart_out, block, BLOCK);
                SERCOM1_USART_Write(uart_out, BLOCK);
            } else {
                nrf_send(block);
            }
        }

        SYSTICK_DelayMs(1);
    }
    return EXIT_FAILURE;
}