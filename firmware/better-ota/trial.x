/* End the image halfway through an aligned pair. USB DFU always erases the
   following word on the same page; only OTA writes a trial tag there. */
SECTIONS {
  .ota_footer : ALIGN(8) {
    LONG(0x3541544F);
    __ota_trial = .;
  } > FLASH
}
INSERT AFTER .gnu.sgstubs;
ASSERT(__ota_trial + 4 <= ORIGIN(FLASH) + LENGTH(FLASH), "No room for OTA trial tag");
