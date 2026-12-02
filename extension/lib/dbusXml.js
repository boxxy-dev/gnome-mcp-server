export const BRIDGE_IFACE_XML = `
<node>
  <interface name="dev.boxxy.GnomeMcp.Bridge1">
    <method name="GetShellInfo">
      <arg type="a{sv}" direction="out" name="info"/>
    </method>
    <method name="ListWindows">
      <arg type="aa{sv}" direction="out" name="windows"/>
    </method>
    <method name="ActOnWindow">
      <arg type="t" direction="in" name="window_id"/>
      <arg type="s" direction="in" name="action"/>
      <arg type="a{sv}" direction="in" name="params"/>
      <arg type="a{sv}" direction="out" name="result"/>
    </method>
    <method name="ListWorkspaces">
      <arg type="aa{sv}" direction="out" name="workspaces"/>
    </method>
    <method name="SwitchWorkspace">
      <arg type="i" direction="in" name="index"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="CaptureScreenPng">
      <arg type="b" direction="in" name="include_cursor"/>
      <arg type="ay" direction="out" name="png_bytes"/>
    </method>
    <method name="CaptureWindowPng">
      <arg type="t" direction="in" name="window_id"/>
      <arg type="b" direction="in" name="include_frame"/>
      <arg type="ay" direction="out" name="png_bytes"/>
    </method>
    <method name="ToggleOverview">
      <arg type="s" direction="in" name="target"/>
      <arg type="b" direction="out" name="visible"/>
    </method>
    <method name="ReadClipboard">
      <arg type="s" direction="in" name="mime_type"/>
      <arg type="s" direction="out" name="text"/>
    </method>
    <method name="WriteClipboard">
      <arg type="s" direction="in" name="text"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
  </interface>
</node>`;
