/* text_upper and text_lower by the rules of Unicode, as the interpreter has
   them. The tables before this are made from src/case_tables.rs. */

static bool rift_case_within(const RiftCaseRange *ranges, size_t n, uint32_t c) {
  size_t from = 0;
  while (from < n) {
    size_t mid = from + (n - from) / 2;
    if (c < ranges[mid].first) n = mid;
    else if (c > ranges[mid].last) from = mid + 1;
    else return true;
  }
  return false;
}

/* Writes the characters that c becomes, and returns how many. */
static size_t rift_case_of(const RiftCaseMap *map, uint32_t c, uint32_t out[3]) {
  size_t from = 0, to = map->n_runs;
  out[0] = c;
  while (from < to) {
    size_t mid = from + (to - from) / 2;
    const RiftCaseRun *run = &map->runs[mid];
    if (c < run->first) to = mid;
    else if (c > run->last) from = mid + 1;
    else {
      if ((c - run->first) % run->step == 0) { out[0] = (uint32_t)((int32_t)c + run->delta); return 1; }
      break;
    }
  }
  from = 0;
  to = map->n_several;
  while (from < to) {
    size_t mid = from + (to - from) / 2;
    const RiftCaseSeveral *s = &map->several[mid];
    if (c < s->from) to = mid;
    else if (c > s->from) from = mid + 1;
    else {
      memcpy(out, s->to, sizeof(s->to));
      return s->to[2] ? 3 : 2;
    }
  }
  return 1;
}

/* A capital sigma at byte at ends a word: the nearest character before it
   that is not ignorable has case, and the nearest after it has not. */
static bool rift_case_final(const uint8_t *s, size_t len, size_t at) {
  uint32_t c = 0;
  size_t i = at;
  do {
    if (i == 0) return false;
    do { --i; } while (i && (s[i] & 0xC0) == 0x80);
    if (!rift_utf8_decode_one(s + i, len - i, &c)) return false;
  } while (rift_case_within(rift_case_ignorable, RIFT_COUNT(rift_case_ignorable), c));
  if (!rift_case_within(rift_case_cased, RIFT_COUNT(rift_case_cased), c)) return false;
  for (i = at + 2; i < len;) {
    size_t step = rift_utf8_decode_one(s + i, len - i, &c);
    if (!step) return true;
    if (!rift_case_within(rift_case_ignorable, RIFT_COUNT(rift_case_ignorable), c)) {
      return !rift_case_within(rift_case_cased, RIFT_COUNT(rift_case_cased), c);
    }
    i += step;
  }
  return true;
}

/* The bytes of the text in its other case, written to out unless it is NULL. */
static size_t rift_case_write(const uint8_t *s, size_t len, bool upper, uint8_t *out) {
  const RiftCaseMap *map = upper ? &rift_case_upper : &rift_case_lower;
  size_t used = 0;
  for (size_t i = 0; i < len;) {
    uint32_t c = 0, to[3];
    size_t step = 1, n = 1;
    if (s[i] < 0x80) {
      c = s[i];
      to[0] = c - (uint32_t)(upper ? 'a' : 'A') < 26 ? c ^ 32 : c;
    } else {
      step = rift_utf8_decode_one(s + i, len - i, &c);
      if (!step) rift_trap("text is not valid UTF-8");
      if (!upper && c == 0x3A3) to[0] = rift_case_final(s, len, i) ? 0x3C2 : 0x3C3;
      else n = rift_case_of(map, c, to);
    }
    for (size_t k = 0; k < n; k++) {
      uint8_t bytes[4];
      size_t width = rift_utf8_encode_one(to[k], bytes);
      if (used > SIZE_MAX / 2 - width) rift_trap("out of memory");
      if (out) memcpy(out + used, bytes, width);
      used += width;
    }
    i += step;
  }
  return used;
}

static RiftVal rift_text_unicode_case(RiftVal text, bool upper) {
  if (rift_text_ascii(text)) return rift_text_case(text, upper);
  const uint8_t *s = (const uint8_t *)rift_text_str(text);
  size_t len = rift_text_byte_len(text);
  RiftText *t = rift_text_alloc_in(NULL, rift_case_write(s, len, upper, NULL));
  rift_case_write(s, len, upper, (uint8_t *)t->data);
  return (RiftVal){ .tag = RK_TEXT, .vtag = 1, .data.p = t };
}
