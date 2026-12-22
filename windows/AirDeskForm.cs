using System.Drawing;
using System.Windows.Forms;

// WinForms needs the whole icon family to select the small caption icon
// independently of the taskbar icon. The shell reads the native /win32icon.
internal class AirDeskForm : Form
{
    static readonly Icon AppIcon = LoadAppIcon();

    static Icon LoadAppIcon()
    {
        using (var stream = typeof(AirDeskForm).Assembly.GetManifestResourceStream("AirDesk.ico"))
            return new Icon(stream);
    }

    protected AirDeskForm()
    {
        Icon = AppIcon;
    }
}
