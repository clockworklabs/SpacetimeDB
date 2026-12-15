namespace MyModule;

using SpacetimeDB;

[SpacetimeDB.Type]
public enum UserKind
{
    Normal,
    Admin,
    SecretThirdThing,
}

[SpacetimeDB.Type]
public partial struct Profile
{
    public string Bio;
}

[SpacetimeDB.Table(Accessor = "User", Public = true)]
public partial struct User
{
    [SpacetimeDB.PrimaryKey]
    public ulong Id;
    public string Name;
    public UserKind Kind;
    public Profile Profile;
}
