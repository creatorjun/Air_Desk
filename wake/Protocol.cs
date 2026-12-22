using System;
using System.Text.RegularExpressions;

namespace AirDesk.Wake
{
    // No commands, file names, addresses or options can be supplied by a peer.
    internal static class Protocol
    {
        const string Prefix = "AirDesk diagnostic/1 ";
        const string Token = "[0-9a-f]{32}";
        const string Id = "[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}";
        static readonly Regex Format = new Regex(@"\A" + Regex.Escape(Prefix) +
            "(" + Token + ")(?: roundtrip| return (" + Id + @"))\z", RegexOptions.CultureInvariant);

        public static string Begin(string token)
        {
            if (token == null || !Regex.IsMatch(token, @"\A" + Token + @"\z"))
                throw new ArgumentException("Invalid diagnostic token.");
            return Prefix + token + " roundtrip";
        }

        public static string Return(string token, string id)
        {
            Begin(token);
            if (id == null || !Regex.IsMatch(id, @"\A" + Id + @"\z"))
                throw new ArgumentException("Invalid diagnostic ID.");
            return Prefix + token + " return " + id;
        }

        public static bool Parse(JobData job, out string token, out string parent)
        {
            token = parent = null;
            if (job == null || job.kind != "task" || job.status != "pending" ||
                job.instruction == null || job.instruction.Length > 120) return false;
            var match = Format.Match(job.instruction);
            if (!match.Success) return false;
            token = match.Groups[1].Value;
            if (match.Groups[2].Success) parent = match.Groups[2].Value;
            return true;
        }
    }
}
