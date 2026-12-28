use std::collections::HashSet;
use std::path::Path;

use rc_core::admin::{PeerSiteSpec, SiteAdminEndpointRequest, SiteReplicationInfo};
use rc_core::{Alias, AliasManager, Error};
use rc_s3::AdminClient;

use super::{read_ca_certificate, validate_site_endpoint};

pub(super) fn has_split_endpoints(aliases: &[Alias]) -> Result<bool, Error> {
    for alias in aliases {
        if let Some(management) = alias.resolve_admin_endpoint(None)?
            && management.origin().ascii_serialization() != validate_site_endpoint(&alias.endpoint)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

struct ManagementSite<'a> {
    alias: &'a Alias,
    client: AdminClient,
    deployment_id: String,
}

impl<'a> ManagementSite<'a> {
    async fn connect(alias: &'a Alias) -> Result<Self, Error> {
        let client = AdminClient::new(alias)?;
        let deployment_id = client.site_replication_deployment_id().await?;
        Ok(Self {
            alias,
            client,
            deployment_id,
        })
    }
}

struct Registration<'a> {
    site: &'a ManagementSite<'a>,
    data_endpoint: String,
    admin_endpoint: String,
    data_ca_cert_pem: String,
    admin_ca_cert_pem: String,
}

impl<'a> Registration<'a> {
    fn new(site: &'a ManagementSite<'a>, data_ca_cert_pem: Option<&str>) -> Result<Self, Error> {
        let alias = site.alias;
        if alias.insecure
            || alias.anonymous
            || alias.access_key.is_empty()
            || alias.secret_key.is_empty()
        {
            return Err(Error::Config(format!(
                "Alias '{}' needs peer credentials and TLS verification for site registration",
                alias.name
            )));
        }
        if alias.session_token()?.is_some() {
            return Err(Error::Config(format!(
                "Alias '{}' needs a peer credential without a session token for site registration",
                alias.name
            )));
        }
        let data_endpoint = validate_site_endpoint(&alias.endpoint)?;
        let admin_endpoint = validate_site_endpoint(site.client.endpoint())?;
        let alias_ca = alias
            .ca_bundle
            .as_deref()
            .map(Path::new)
            .map(read_ca_certificate)
            .transpose()?
            .unwrap_or_default();
        let data_ca_cert_pem = data_ca_cert_pem
            .unwrap_or(if data_endpoint.starts_with("https://") {
                &alias_ca
            } else {
                ""
            })
            .to_string();
        let admin_ca_cert_pem = if admin_endpoint.starts_with("https://") {
            alias_ca
        } else {
            String::new()
        };
        Ok(Self {
            site,
            data_endpoint,
            admin_endpoint,
            data_ca_cert_pem,
            admin_ca_cert_pem,
        })
    }

    fn request(&self, expected_revision: u64) -> SiteAdminEndpointRequest<'_> {
        SiteAdminEndpointRequest {
            data_endpoint: &self.data_endpoint,
            admin_endpoint: &self.admin_endpoint,
            data_ca_cert_pem: &self.data_ca_cert_pem,
            admin_ca_cert_pem: &self.admin_ca_cert_pem,
            access_key: &self.site.alias.access_key,
            secret_key: &self.site.alias.secret_key,
            expected_deployment_id: &self.site.deployment_id,
            expected_revision,
        }
    }
}

pub(super) async fn register_add_sites(
    aliases: &[Alias],
    sites: &mut [PeerSiteSpec],
) -> Result<(), Error> {
    let owners = futures::future::try_join_all(aliases.iter().map(ManagementSite::connect)).await?;
    distinct_deployments(&owners)?;
    let registrations = owners
        .iter()
        .map(|site| Registration::new(site, None))
        .collect::<Result<Vec<_>, _>>()?;
    register_on_owners(&owners, &registrations, false).await?;
    for (site, registration) in sites.iter_mut().zip(registrations) {
        site.ca_cert_pem = registration.data_ca_cert_pem;
    }
    Ok(())
}

pub(super) async fn register_edited_site(
    coordinator: &Alias,
    peer_alias: &Alias,
    info: &SiteReplicationInfo,
    deployment_id: &str,
    data_endpoint: &str,
    data_ca_cert_pem: &str,
) -> Result<(), Error> {
    if validate_site_endpoint(&peer_alias.endpoint)? != data_endpoint {
        return Err(Error::Config(
            "The peer alias data endpoint must match the selected site's S3 endpoint or --endpoint"
                .to_string(),
        ));
    }
    let peer = ManagementSite::connect(peer_alias).await?;
    if !peer.deployment_id.eq_ignore_ascii_case(deployment_id) {
        return Err(Error::Conflict(
            "The peer alias management endpoint identifies a different deployment".to_string(),
        ));
    }
    let registration = Registration::new(&peer, Some(data_ca_cert_pem))?;
    let coordinator = ManagementSite::connect(coordinator).await?;
    let aliases = AliasManager::new()?.list()?;
    let remaining = info
        .sites
        .iter()
        .filter(|site| {
            !site.deployment_id().is_some_and(|id| {
                id.eq_ignore_ascii_case(deployment_id)
                    || id.eq_ignore_ascii_case(&coordinator.deployment_id)
            })
        })
        .map(|site| {
            let id = site.deployment_id().ok_or_else(|| {
                Error::Conflict("A configured site has no deployment ID".to_string())
            })?;
            let endpoint = validate_site_endpoint(site.endpoint().unwrap_or_default())?;
            let alias = alias_for_data_origin(&aliases, &endpoint, site.name())?;
            Ok((alias, id))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let mut owners =
        futures::future::try_join_all(remaining.into_iter().map(|(alias, id)| async move {
            let site = ManagementSite::connect(alias).await?;
            if !site.deployment_id.eq_ignore_ascii_case(id) {
                return Err(Error::Conflict(format!(
                    "Management address for alias '{}' identifies a different deployment",
                    alias.name
                )));
            }
            Ok(site)
        }))
        .await?;
    if peer.deployment_id != coordinator.deployment_id {
        owners.push(coordinator);
    }
    // The selected site's own registration controls which S3 origin it advertises.
    let owners = owners.iter().chain(std::iter::once(&peer));
    distinct_deployments(owners.clone())?;
    register_on_owners(owners, &[registration], true).await
}

fn alias_for_data_origin<'a>(
    aliases: &'a [Alias],
    endpoint: &str,
    site_name: Option<&str>,
) -> Result<&'a Alias, Error> {
    let mut matches = aliases.iter().filter(|alias| {
        validate_site_endpoint(&alias.endpoint).is_ok_and(|origin| origin == endpoint)
    });
    let first = matches.next().ok_or_else(|| {
        Error::Config(format!(
            "No alias is configured for the S3 endpoint '{endpoint}'"
        ))
    })?;
    let Some(second) = matches.next() else {
        return Ok(first);
    };
    [first, second]
        .into_iter()
        .chain(matches)
        .find(|alias| Some(alias.name.as_str()) == site_name)
        .ok_or_else(|| {
            Error::Config(format!(
                "Multiple aliases match the S3 endpoint '{endpoint}'"
            ))
        })
}

fn distinct_deployments<'a>(
    owners: impl IntoIterator<Item = &'a ManagementSite<'a>>,
) -> Result<(), Error> {
    let mut seen = HashSet::new();
    for site in owners {
        if !seen.insert(site.deployment_id.as_str()) {
            return Err(Error::Conflict(
                "More than one alias identifies the same site replication deployment".to_string(),
            ));
        }
    }
    Ok(())
}

async fn register_on_owners<'a>(
    owners: impl IntoIterator<Item = &'a ManagementSite<'a>>,
    registrations: &'a [Registration<'a>],
    replace: bool,
) -> Result<(), Error> {
    let pairs = owners.into_iter().flat_map(|owner| {
        registrations
            .iter()
            .map(move |registration| (owner, registration))
    });
    let plan = futures::future::try_join_all(pairs.map(|(owner, registration)| async move {
        let current = owner
            .client
            .site_replication_admin_endpoint(&registration.site.deployment_id)
            .await?;
        let revision = match current {
            None => Some(0),
            Some(binding) if replace => Some(binding.revision),
            Some(binding) if binding.data_endpoint == registration.data_endpoint
                && binding.admin_endpoint == registration.admin_endpoint => None,
            Some(_) => return Err(Error::Conflict(format!(
                "Alias '{}' has a different registration for '{}'; use site replication edit to change it",
                owner.alias.name, registration.site.alias.name
            ))),
        };
        Ok((owner, registration, revision))
    }))
    .await?;
    for (owner, registration, revision) in plan {
        if let Some(revision) = revision {
            owner
                .client
                .register_site_admin_endpoint(&registration.request(revision))
                .await?;
        }
    }
    Ok(())
}
