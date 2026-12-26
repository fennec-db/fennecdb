using System.Net;
using System.Net.Sockets;
using System.Text;
using Xunit;

namespace FennecDb.Tests;

/// <summary>
/// A token as a client's requests carry it. HttpClient refused one ending in a line break, as a file read whole does,
/// at every request; against a stand-in that notes the header as it came over its connection.
/// </summary>
public sealed class TokenTests
{
    /// <summary>A server on a port of its own that answers every request <c>{"ok":0}</c> and notes its Authorization.</summary>
    sealed class Noting : IDisposable
    {
        readonly TcpListener _listener = new(IPAddress.Loopback, 0);
        readonly List<string?> _came = [];

        public Noting()
        {
            _listener.Start();
            _ = Task.Run(async () =>
            {
                while (true)
                {
                    try { _ = Answer(await _listener.AcceptTcpClientAsync()); }
                    catch (Exception e) when (e is SocketException or ObjectDisposedException or InvalidOperationException) { return; }
                }
            });
        }

        public string Url => $"http://127.0.0.1:{((IPEndPoint)_listener.LocalEndpoint).Port}";

        public List<string?> Came()
        {
            lock (_came) return [.. _came];
        }

        async Task Answer(TcpClient client)
        {
            using var _ = client;
            var stream = client.GetStream();
            var read = new StringBuilder();
            var buf = new byte[65536];
            while (!read.ToString().Contains("\r\n\r\n"))
            {
                var n = await stream.ReadAsync(buf);
                if (n == 0) return;
                read.Append(Encoding.UTF8.GetString(buf, 0, n));
            }
            var said = read.ToString().Split("\r\n").FirstOrDefault(l => l.StartsWith("Authorization:"));
            lock (_came) _came.Add(said?["Authorization: ".Length..]);
            await stream.WriteAsync("HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n{\"ok\":0}"u8.ToArray());
        }

        public void Dispose() => _listener.Stop();
    }

    [Theory]
    [InlineData("s3cr3t", "Bearer s3cr3t")]
    [InlineData("s3cr3t\n", "Bearer s3cr3t")]
    [InlineData("s3cr3t\r\n", "Bearer s3cr3t")]
    [InlineData(" \t\f s3cr3t \n\n", "Bearer s3cr3t")]
    // White space inside is the token's own.
    [InlineData("two\twords here", "Bearer two\twords here")]
    // None, as an empty one is none.
    [InlineData("\n", null)]
    [InlineData(" \r\n", null)]
    [InlineData("", null)]
    [InlineData(null, null)]
    public async Task TheWhiteSpaceAroundATokenIsNoneOfIt(string? token, string? carried)
    {
        using var server = new Noting();
        using var db = new FennecClient(server.Url, new() { Token = token });
        await db.QueryAsync("get t");
        await db.WithIdempotencyKey("k").ExecAsync("put t {n: 1}");
        await db.BatchAsync([new("get t")]);
        await db.From("t").RowsAsync();
        Assert.Equal([carried, carried, carried, carried], server.Came());
    }

    const string Control = "the token holds a line break or another control character, which no request can send (Parameter 'options')";
    const string Letter = "the token holds a letter outside ASCII, which HttpClient cannot send (Parameter 'options')";

    [Theory]
    [InlineData("s3cr3t\nof two lines", Control)]
    [InlineData("s3c\rr3t", Control)]
    [InlineData("s3c\0r3t", Control)]
    [InlineData("s3c\u001br3t", Control)]
    [InlineData("s3cr3t\u007f", Control)]
    [InlineData("s3cr3t-é", Letter)]
    [InlineData("s3cr3t-ş", Letter)]
    [InlineData("s3cr3t\u00a0", Letter)]
    public void ATokenNoRequestCarriesIsRefusedWhereItIsGivenAndNeverShown(string token, string words)
    {
        var e = Assert.Throws<ArgumentException>(() => new FennecClient("http://127.0.0.1:1", new() { Token = token }));
        Assert.Equal(words, e.Message);
        Assert.DoesNotContain("s3c", e.ToString());
        Assert.DoesNotContain("r3t", e.ToString());
    }

    /// <summary>A caller's HttpClient may send a letter outside ASCII, as the server reads it: in UTF-8.</summary>
    [Fact]
    public async Task ACallersHttpClientSendsTheLettersItCan()
    {
        using var server = new Noting();
        using var http = new HttpClient(new SocketsHttpHandler { RequestHeaderEncodingSelector = (_, _) => Encoding.UTF8 });
        using var db = new FennecClient(server.Url, new() { Token = "s3cr3t-ş\n", HttpClient = http });
        await db.QueryAsync("get t");
        Assert.Equal(["Bearer s3cr3t-ş"], server.Came());
    }
}
