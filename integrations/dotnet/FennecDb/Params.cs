using System.Collections;
using System.Globalization;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace FennecDb;

// {"query": ..., "params": [...]}, one line: a batch's lines are its statements.
static class Params
{
    public static void WriteBody(Stream to, string query, IReadOnlyList<object?>? parameters)
    {
        using var w = new Utf8JsonWriter(to);
        w.WriteStartObject();
        w.WriteString("query", query);
        w.WriteStartArray("params");
        foreach (var p in parameters ?? [])
            Write(w, p);
        w.WriteEndArray();
        w.WriteEndObject();
    }

    // A float, alone or in a vector, goes as text that reads back as it
    // exactly, and bytes as their numbers; the rest as System.Text.Json
    // writes it -- a list as an array, a dictionary or an object as a json
    // field's value.
    static void Write(Utf8JsonWriter w, object? v)
    {
        switch (v)
        {
            case null: w.WriteNullValue(); break;
            case string s: w.WriteStringValue(s); break;
            case bool b: w.WriteBooleanValue(b); break;
            case float f: w.WriteRawValue(F32(f), skipInputValidation: true); break;
            case double d:
                if (!double.IsFinite(d)) throw new ArgumentException($"{d} is no number JSON can carry");
                w.WriteNumberValue(d);
                break;
            case int or long or short or sbyte or byte or ushort or uint or ulong or decimal:
                w.WriteRawValue(Convert.ToString(v, CultureInfo.InvariantCulture)!, skipInputValidation: true);
                break;
            case float[] a: Vector(w, a); break;
            case ReadOnlyMemory<float> m: Vector(w, m.Span); break;
            case Memory<float> m: Vector(w, m.Span); break;
            case byte[] a: Bytes.Write(w, a); break;
            case ReadOnlyMemory<byte> m: Bytes.Write(w, m.Span); break;
            case Memory<byte> m: Bytes.Write(w, m.Span); break;
            case JsonElement e: e.WriteTo(w); break;
            case IDictionary dict:
                w.WriteStartObject();
                foreach (DictionaryEntry kv in dict)
                {
                    w.WritePropertyName(Convert.ToString(kv.Key, CultureInfo.InvariantCulture)!);
                    Write(w, kv.Value);
                }
                w.WriteEndObject();
                break;
            case IEnumerable list:
                w.WriteStartArray();
                foreach (var x in list) Write(w, x);
                w.WriteEndArray();
                break;
            default: JsonSerializer.Serialize(w, v, v.GetType(), Members); break;
        }
    }

    // How an object's members go: as System.Text.Json writes them, but for bytes, and for what is no value.
    static readonly JsonSerializerOptions Members = Bytes.With(new()
    {
        Converters = { new OfText<Computed>(), new OfText<Cond>(), new OfText<Param>(), new OfText<Query>() },
    });

    // What is a part of a statement's text, met in an object or among the parameters: refused in the builder's words,
    // where System.Text.Json wrote its properties.
    sealed class OfText<T> : JsonConverter<T>
    {
        public override T Read(ref Utf8JsonReader r, Type type, JsonSerializerOptions options) => throw new NotSupportedException();
        public override void Write(Utf8JsonWriter w, T v, JsonSerializerOptions options) => Builder.NotText(v);
    }

    static void Vector(Utf8JsonWriter w, ReadOnlySpan<float> v)
    {
        w.WriteStartArray();
        foreach (var f in v) w.WriteRawValue(F32(f), skipInputValidation: true);
        w.WriteEndArray();
    }

    // The shortest decimal that reads back as f. The server reads a number as
    // a double and rounds that to a float, and one float -- 7.038531e-26 --
    // has a shortest text whose double lies exactly between it and the next
    // float and rounds away: that one goes as its double's text, which
    // rounds back to it.
    internal static string F32(float f)
    {
        if (!float.IsFinite(f)) throw new ArgumentException($"{f} is no number JSON can carry");
        var s = f.ToString("R", CultureInfo.InvariantCulture);
        if ((float)double.Parse(s, CultureInfo.InvariantCulture) != f)
            s = ((double)f).ToString("R", CultureInfo.InvariantCulture);
        return s;
    }
}

// A byte[] and a Memory of bytes are the list of their numbers, what a bytes field holds and every other client
// sends. System.Text.Json writes them as base64, which the field takes as the text it is: it held the base64's
// letters, and answered them to a byte[] that could not read its list.
static class Bytes
{
    public static JsonSerializerOptions With(JsonSerializerOptions options)
    {
        options.Converters.Add(new OfArray());
        options.Converters.Add(new OfMemory());
        options.Converters.Add(new OfReadOnlyMemory());
        return options;
    }

    public static void Write(Utf8JsonWriter w, ReadOnlySpan<byte> v)
    {
        w.WriteStartArray();
        foreach (var b in v) w.WriteNumberValue(b);
        w.WriteEndArray();
    }

    // A bytes field's list, or the base64 a text field holds, which System.Text.Json reads. A null comes to a
    // Memory's converter alone: System.Text.Json reads a byte[]'s itself.
    static byte[]? Read(ref Utf8JsonReader r)
    {
        if (r.TokenType == JsonTokenType.Null) return null;
        if (r.TokenType != JsonTokenType.StartArray) return r.GetBytesFromBase64();
        var bytes = new List<byte>();
        while (r.Read() && r.TokenType != JsonTokenType.EndArray) bytes.Add(r.GetByte());
        return bytes.ToArray();
    }

    sealed class OfArray : JsonConverter<byte[]>
    {
        public override byte[]? Read(ref Utf8JsonReader r, Type type, JsonSerializerOptions options) => Bytes.Read(ref r);
        public override void Write(Utf8JsonWriter w, byte[] v, JsonSerializerOptions options) => Bytes.Write(w, v);
    }

    sealed class OfMemory : JsonConverter<Memory<byte>>
    {
        public override bool HandleNull => true; // a field holding none is an empty one, as System.Text.Json reads it
        public override Memory<byte> Read(ref Utf8JsonReader r, Type type, JsonSerializerOptions options) => Bytes.Read(ref r);
        public override void Write(Utf8JsonWriter w, Memory<byte> v, JsonSerializerOptions options) => Bytes.Write(w, v.Span);
    }

    sealed class OfReadOnlyMemory : JsonConverter<ReadOnlyMemory<byte>>
    {
        public override bool HandleNull => true;
        public override ReadOnlyMemory<byte> Read(ref Utf8JsonReader r, Type type, JsonSerializerOptions options) => Bytes.Read(ref r);
        public override void Write(Utf8JsonWriter w, ReadOnlyMemory<byte> v, JsonSerializerOptions options) => Bytes.Write(w, v.Span);
    }
}
