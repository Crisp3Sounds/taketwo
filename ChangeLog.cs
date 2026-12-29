using System.Reflection;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Media;

namespace Taketwo;

/// <summary>A small window listing what changed in each version, read from CHANGELOG.md.</summary>
public sealed class ChangeLog : Window
{
    public ChangeLog()
    {
        Title = "What's new"; Width = 420; Height = 480; CanResize = false; ShowInTaskbar = false; WindowStartupLocation = WindowStartupLocation.CenterOwner;
        var list = new StackPanel { Margin = new Thickness(24, 20), Spacing = 6 };
        using var r = new StreamReader(Assembly.GetExecutingAssembly().GetManifestResourceStream("CHANGELOG.md")!);
        while (r.ReadLine() is { } line)
            if (line.StartsWith("## "))
            {
                var here = line[3..].Trim() == Win.Updater.Current.ToString();
                list.Children.Add(new TextBlock { Text = line[3..].Trim() + (here ? ", your version" : ""), FontSize = 16, FontWeight = FontWeight.Bold, Margin = new Thickness(0, list.Children.Count == 0 ? 0 : 14, 0, 0) });
            }
            else if (line.StartsWith("- "))
            {
                var row = new Grid { ColumnDefinitions = new ColumnDefinitions("16,*") };
                var text = new TextBlock { Text = line[2..], TextWrapping = TextWrapping.Wrap }; Grid.SetColumn(text, 1);
                row.Children.Add(new TextBlock { Text = "•" }); row.Children.Add(text); list.Children.Add(row);
            }
        Content = new ScrollViewer { Content = list };
        KeyDown += (_, e) => { if (e.Key == Avalonia.Input.Key.Escape) Close(); };
    }
}
