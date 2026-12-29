// ESP32-C3 SuperMini: serves the SSTV web app, replays a saved beacon
// and passes USB serial through to the modem.
// Board "ESP32C3 Dev Module", USB CDC On Boot enabled.
#include <WiFi.h>
#include <WebServer.h>
#include <LittleFS.h>
#include <Preferences.h>
#include "page.h"

#define MODEM_RX 20        // <- SAM PA00
#define MODEM_TX 21        // -> SAM PA01
#define AP_NAME "SSTV-Beacon"
#define AP_PASS "change-me-73"   // at least 8 characters

WebServer server(80);
Preferences prefs;
String rxHex;              // bytes from the modem, waiting for the browser
File beacon;               // open while a beacon is being transmitted
uint32_t everyMin = 0, lastRun = 0, lastRx = 0, lastFrame = 0;

// Latch: one sender owns the modem until it has been quiet for LATCH_MS.
#define LATCH_MS 3000
enum Source { NOBODY, USB_HOST, WIFI_HOST };
Source owner = NOBODY;
uint32_t latchedAt = 0;

bool latched() { return owner != NOBODY && millis() - latchedAt < LATCH_MS; }

bool claim(Source who) {
  if (beacon || (latched() && owner != who)) return false;
  owner = who;
  latchedAt = millis();
  return true;
}

// Tell the USB side that its data was dropped (a normal 32-byte app frame, type 14).
void sendBusy() {
  static uint32_t last = 0;
  if (millis() - last < 500) return;
  last = millis();
  uint8_t f[32] = {0xA5, 14};
  uint16_t crc = 0xFFFF;
  for (int i = 0; i < 30; i++) {
    crc ^= f[i] << 8;
    for (int b = 0; b < 8; b++) crc = crc & 0x8000 ? (crc << 1) ^ 0x1021 : crc << 1;
  }
  f[30] = crc & 255;
  f[31] = crc >> 8;
  Serial.write(f, sizeof f);
}

int nibble(char c) { return c <= '9' ? c - '0' : (c | 32) - 'a' + 10; }

size_t fromHex(const String &in, uint8_t *out, size_t max) {
  size_t n = min((size_t)in.length() / 2, max);
  for (size_t i = 0; i < n; i++) out[i] = nibble(in[2 * i]) << 4 | nibble(in[2 * i + 1]);
  return n;
}

void handleBody(Print &to) {
  static uint8_t buf[1024];
  size_t n = fromHex(server.arg("plain"), buf, sizeof buf);
  if (to.write(buf, n) == n) server.send(200, "text/plain", "ok");
  else server.send(500, "text/plain", "write failed (flash full?)");
}

void setup() {
  Serial.setRxBufferSize(4096);        // USB passthrough to the modem
  Serial.setTxTimeoutMs(0);            // never stall when no computer is listening
  Serial.begin(115200);
  Serial1.setRxBufferSize(4096);
  Serial1.begin(115200, SERIAL_8N1, MODEM_RX, MODEM_TX);
  LittleFS.begin(true);
  prefs.begin("sstv");
  everyMin = prefs.getUInt("every", 0);

  WiFi.mode(WIFI_AP);                   // access point only
  WiFi.softAP(AP_NAME, AP_PASS);
  WiFi.setTxPower(WIFI_POWER_8_5dBm);   // many SuperMinis are unstable at full power

  server.on("/", [] {
    server.sendHeader("Content-Encoding", "gzip");
    server.send_P(200, "text/html", (PGM_P)PAGE, sizeof PAGE);
  });
  server.on("/esp", [] { server.send(200, "text/plain", "sstv"); });
  server.on("/status", [] { server.send(200, "text/plain", String(everyMin)); });
  server.on("/read", [] { server.send(200, "text/plain", rxHex); rxHex = ""; });
  server.on("/write", HTTP_POST, [] {
    if (claim(WIFI_HOST)) handleBody(Serial1);
    else server.send(503, "text/plain", beacon ? "beacon is transmitting" : "USB is using the modem");
  });
  server.on("/store", HTTP_POST, [] {
    File f = LittleFS.open("/beacon.bin", server.arg("first") == "1" ? "w" : "a");
    if (f) { handleBody(f); f.close(); }
    else server.send(500, "text/plain", "no storage");
  });
  server.on("/beacon", HTTP_POST, [] {
    everyMin = server.arg("every").toInt();
    prefs.putUInt("every", everyMin);
    if (beacon) beacon.close();
    lastRun = millis() - everyMin * 60000UL + 5000;   // first run in 5 s
    server.send(200, "text/plain", "ok");
  });
  server.begin();
  lastRun = millis();
}

void loop() {
  server.handleClient();

  uint8_t chunk[256];
  // Modem -> USB and Wi-Fi
  size_t n = min((size_t)Serial1.available(), sizeof chunk);
  if (n) {
    n = Serial1.read(chunk, n);
    Serial.write(chunk, n);
    if (rxHex.length() > 8192) rxHex = "";   // nobody is reading over Wi-Fi
    for (size_t i = 0; i < n; i++) {
      char two[3];
      snprintf(two, sizeof two, "%02x", chunk[i]);
      rxHex += two;
    }
    lastRx = millis();
  }
  // USB -> modem (dropped while Wi-Fi or the beacon holds it)
  n = min((size_t)Serial.available(), sizeof chunk);
  if (n) {
    n = Serial.read(chunk, n);
    if (claim(USB_HOST)) Serial1.write(chunk, n);
    else sendBusy();
  }

  uint32_t now = millis();
  if (!beacon && everyMin && now - lastRun >= everyMin * 60000UL) {
    if (now - lastRx < 5000 || latched()) return;   // listen before talk
    beacon = LittleFS.open("/beacon.bin", "r");
    lastRun = now;
  }
  if (beacon && now - lastFrame >= 18) {
    uint8_t frame[32];
    if (beacon.read(frame, 32) == 32) Serial1.write(frame, 32);
    else beacon.close();
    lastFrame = now;
  }
}
