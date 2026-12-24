# Real mouse movement, so the browser sees an active user.
Add-Type -Name M -Namespace W -MemberDefinition '[DllImport("user32.dll")] public static extern void mouse_event(uint f, int dx, int dy, uint d, System.UIntPtr e);'
while ($true) {
  [W.M]::mouse_event(1, 5, 0, 0, [UIntPtr]::Zero); Start-Sleep -Seconds 3
  [W.M]::mouse_event(1, -5, 0, 0, [UIntPtr]::Zero); Start-Sleep -Seconds 3
}
