/* leanffi 的相容層測試用 C shim（不需要 GUI）：只用 lean.h 的 API。 */
#include <lean/lean.h>
#include <string.h>
#include <stdlib.h>

/* 字串：a ++ "-" ++ b（借用兩者） */
LEAN_EXPORT lean_obj_res ruolean_test_concat(b_lean_obj_arg a, b_lean_obj_arg b) {
  size_t na = lean_string_size(a) - 1, nb = lean_string_size(b) - 1;
  char* buf = malloc(na + nb + 2);
  memcpy(buf, lean_string_cstr(a), na);
  buf[na] = '-';
  memcpy(buf + na + 1, lean_string_cstr(b), nb);
  buf[na + nb + 1] = 0;
  lean_object* r = lean_mk_string(buf);
  free(buf);
  return r;
}

/* 陣列：建立 [0, 1, ..., n-1]（裝箱的 Nat） */
LEAN_EXPORT lean_obj_res ruolean_test_range(size_t n) {
  lean_object* a = lean_alloc_array(n, n);
  for (size_t i = 0; i < n; i++) lean_array_set_core(a, i, lean_box(i));
  return a;
}

/* 閉包：f x 套用兩次（擁有 f、x） */
LEAN_EXPORT lean_obj_res ruolean_test_twice(lean_obj_arg f, lean_obj_arg x) {
  lean_inc(f);
  lean_object* y = lean_apply_1(f, x);
  return lean_apply_1(f, y);
}

/* IO 結果：ok n*2 或 userError */
LEAN_EXPORT lean_obj_res ruolean_test_io(size_t n) {
  if (n == 0) return lean_io_result_mk_error(lean_mk_io_user_error(lean_mk_string("zero")));
  return lean_io_result_mk_ok(lean_box(n * 2));
}

/* 外部物件：計數器，finalize 時把全域計數加一 */
static int g_finalized = 0;
static void counter_finalize(void* p) { free(p); g_finalized++; }
static void counter_foreach(void* p, b_lean_obj_arg f) { (void)p; (void)f; }
static lean_external_class* g_cls = NULL;
LEAN_EXPORT lean_obj_res ruolean_test_counter(size_t start) {
  if (!g_cls) g_cls = lean_register_external_class(counter_finalize, counter_foreach);
  size_t* p = malloc(sizeof(size_t));
  *p = start;
  return lean_alloc_external(g_cls, p);
}
LEAN_EXPORT size_t ruolean_test_counter_get(b_lean_obj_arg o) { return *(size_t*)lean_get_external_data(o); }
LEAN_EXPORT int ruolean_test_finalized(void) { return g_finalized; }
