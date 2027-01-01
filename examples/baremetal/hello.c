#include <stdint.h>

void serial_write(int64_t port, int64_t value) {
    uint8_t status;
    do {
        __asm__ volatile ("inb %1, %0" : "=a"(status) : "Nd"((uint16_t)(port + 5)));
    } while (!(status & 0x20));  // Wait for an empty transmit holding register.
    __asm__ volatile ("outb %0, %1" : : "a"((uint8_t)value), "Nd"((uint16_t)port));
}
