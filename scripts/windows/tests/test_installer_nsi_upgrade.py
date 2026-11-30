"""Static checks of src-tauri/nsis/installer.nsi upgrade handling (D33).

makensis cannot compile the template outside tauri-bundler (it has {{...}}
placeholders), so these tests pin the script text. Behaviour of the compiled
installer still needs a Windows run.
"""
import re
import unittest
from pathlib import Path

NSI = Path(__file__).resolve().parents[3] / "src-tauri" / "nsis" / "installer.nsi"


def read():
    return NSI.read_text(encoding="utf-8")


def function_body(text, name):
    m = re.search(r"^Function %s\b.*?^FunctionEnd" % re.escape(name), text, re.S | re.M)
    assert m, "Function %s not found" % name
    return m.group(0)


def nsis_branch(text):
    body = function_body(text, "PageLeaveReinstall")
    start = body.index("${Else}\n      ; Older builds wrote InstallLocation")
    end = body.index("reinst_done:")
    return body[start:end]


class MissingOrFailingUninstaller(unittest.TestCase):
    def test_missing_uninstaller_is_checked_before_it_is_executed(self):
        branch = nsis_branch(read())
        check = branch.index('${IfNot} ${FileExists} "$R2"')
        run = branch.index("ExecWait '$R1' $0")
        self.assertLess(check, run)

    def test_missing_uninstaller_shows_message_removes_stale_entry_and_continues(self):
        branch = nsis_branch(read())
        block = branch[branch.index('${IfNot} ${FileExists} "$R2"'):branch.index("${EndIf}", branch.index('${IfNot} ${FileExists} "$R2"'))]
        self.assertIn("MessageBox", block)
        self.assertIn("/SD IDOK", block, "silent mode must not wait for a click")
        self.assertIn("Call RemoveStaleUninstallEntry", block)
        self.assertIn("Goto reinst_done", block)
        self.assertNotIn("Abort", block)

    def test_stale_entry_removal_touches_only_the_nebulae_uninstall_key(self):
        body = function_body(read(), "RemoveStaleUninstallEntry")
        deletes = re.findall(r"^\s*(Delete\w+|RMDir)\b(.*)$", body, re.M)
        self.assertEqual(deletes, [("DeleteRegKey", ' SHCTX "${UNINSTKEY}"')])

    def test_nonzero_uninstaller_exit_shows_message_and_continues(self):
        text = read()
        body = function_body(text, "PageLeaveReinstall")
        marker = body.index("The previous Nebulae uninstaller did not finish")
        window = body[marker - 200:marker + 400]
        self.assertIn("/SD IDOK", window)
        self.assertIn("Goto reinst_done", window)
        self.assertLess(marker, body.index('MessageBox MB_ICONEXCLAMATION "$(unableToUninstall)"'))

    def test_silent_mode_never_aborts_on_uninstaller_cancel_code(self):
        body = function_body(read(), "PageLeaveReinstall")
        self.assertIn("${AndIfNot} ${Silent}", body)

    def test_installer_never_sets_a_failing_exit_code_for_this_path(self):
        body = function_body(read(), "PageLeaveReinstall")
        self.assertNotIn("SetErrorLevel", body)


class QuotedRegistryValues(unittest.TestCase):
    def test_strip_quotes_function_removes_both_quotes(self):
        body = function_body(read(), "StripQuotes")
        self.assertIn("StrCmp $1 '\"' 0 +2", body)
        self.assertIn('StrCpy $0 $0 "" 1', body)
        self.assertIn("StrCpy $0 $0 -1", body)

    def test_reinstall_reads_are_stripped(self):
        branch = nsis_branch(read())
        for key in ('"${MANUPRODUCTKEY}" ""', '"${UNINSTKEY}" "InstallLocation"'):
            read_at = branch.index("ReadRegStr $4 SHCTX " + key)
            after = branch[read_at:read_at + 120]
            self.assertIn("Call StripQuotes", after, key)

    def test_restore_previous_install_location_strips_quotes_before_use(self):
        body = function_body(read(), "RestorePreviousInstallLocation")
        self.assertLess(body.index("Call StripQuotes"), body.index("StrCpy $INSTDIR $4"))

    def test_uninstall_string_itself_stays_quoted(self):
        # The registered path may contain spaces, so only the checked copy is stripped.
        text = read()
        self.assertIn('"UninstallString" "$\\"$INSTDIR\\uninstall.exe$\\""', text)


class SectionOrderUnchanged(unittest.TestCase):
    def test_sections_keep_their_order(self):
        text = read()
        names = re.findall(r"^Section\s+(\S+)", text, re.M)
        self.assertEqual(names, ["WebView2", "Install", "Uninstall"])


if __name__ == "__main__":
    unittest.main()
