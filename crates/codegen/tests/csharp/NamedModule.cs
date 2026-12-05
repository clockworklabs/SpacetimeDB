using System;
using System.IO;
using System.Runtime.Serialization.Json;
using System.Text;
using SpacetimeDB;

class Program
{
    static void Main()
    {
        var json = new DataContractJsonSerializer(typeof(Person));
        using var payload = new MemoryStream(Encoding.UTF8.GetBytes("{\"DisplayName\":\"Alice\"}"));
        var person = (Person)json.ReadObject(payload)!;
        if (person.DisplayName != "Alice")
            throw new Exception("Could not read a saved Person");

        using var output = new MemoryStream();
        json.WriteObject(output, person);
        if (Encoding.UTF8.GetString(output.ToArray()) != "{\"DisplayName\":\"Alice\"}")
            throw new Exception("Person JSON contract changed");

        var from = new QueryBuilder().From;
        var sql = from.Person().Where(p => p.DisplayName.Eq("Alice")).ToSql();
        if (!sql.Contains("\"display_name\""))
            throw new Exception(sql);
        var verbatim = from.Module.Person().Where(p => p.DisplayName.Eq("Alice")).ToSql();
        if (!verbatim.Contains("\"DisplayName\""))
            throw new Exception(verbatim);
    }

    static void Ping(DbConnection db)
    {
        db.Reducers.RootPing();
        db.Reducers.Module.ChildPing();
    }
}
