using System.Windows.Forms;
class Mine { static void Main(string[] a) { var f = new Form(); f.Text = a.Length > 0 ? a[0] : "Mine"; f.Width = 400; f.Height = 300; Application.Run(f); } }
